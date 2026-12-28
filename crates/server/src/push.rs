//! `POST /push`: takes a notification from a member's web page to a push service, which a page
//! may not ask itself (the services allow no other site's requests). The app asks them directly.
//! The body is encrypted for the phone it goes to; nothing of it is kept or logged. Only for who
//! is in a room now (not one the apps make for themselves), and only to the push services there are.

use crate::Server;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use protocol::PeerId;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// Notifications a member may have taken in a minute (a page gathers a phone's to one in 10 s).
const PER_MINUTE: u32 = 60;
/// Asked of the services at once, by everyone.
const AT_ONCE: usize = 16;
/// The services take 4096 bytes; the rest of a request is its address and header.
const MAX_BODY: usize = 4096;
const MAX_REQUEST: usize = 2 * MAX_BODY + 4096;
const MAX_TTL: u32 = 7 * 86_400;

#[derive(Deserialize)]
struct Ask {
    /// The member's place, as `Welcome` gave it.
    id: PeerId,
    token: String,
    endpoint: String,
    authorization: String,
    ttl: u32,
    /// Hex.
    body: String,
}

struct Limits {
    /// Each member's minute: since when, how many.
    minutes: Mutex<HashMap<PeerId, (Instant, u32)>>,
    at_once: Arc<Semaphore>,
}

impl Limits {
    fn take(&self, id: PeerId, now: Instant) -> bool {
        let mut m = self.minutes.lock().unwrap();
        m.retain(|_, (since, _)| now.duration_since(*since) < Duration::from_secs(60));
        let n = &mut m.entry(id).or_insert((now, 0)).1;
        *n += 1;
        *n <= PER_MINUTE
    }
}

pub(crate) fn route() -> MethodRouter<Arc<Server>> {
    let limits = Arc::new(Limits { minutes: Mutex::default(), at_once: Arc::new(Semaphore::new(AT_ONCE)) });
    axum::routing::post(move |State(server): State<Arc<Server>>, text: String| {
        let limits = limits.clone();
        async move { forward(&server, &limits, &text).await }
    })
    .layer(DefaultBodyLimit::max(MAX_REQUEST))
}

/// For a page of any address: who may ask is the token's to say, and no cookie is ever sent.
fn answer(status: StatusCode, text: impl Into<String>) -> Response {
    (status, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::CONTENT_TYPE, "application/json")], text.into()).into_response()
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len() % 2 == 0 && s.is_ascii()).then(|| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())?
}

async fn forward(server: &Server, limits: &Limits, text: &str) -> Response {
    let refuse = |status, why: &str| answer(status, format!("{{\"error\":\"{why}\"}}"));
    let Ok(ask) = serde_json::from_str::<Ask>(text) else { return refuse(StatusCode::BAD_REQUEST, "not a notification") };
    let here = server.rooms.lock().unwrap().peers.get(&ask.id).is_some_and(|p| p.token == ask.token && protocol::service::kind(&p.room).is_none());
    if !here {
        return refuse(StatusCode::FORBIDDEN, "not in a room");
    }
    if protocol::push::origin(&ask.endpoint).is_none() {
        return refuse(StatusCode::BAD_REQUEST, "not a push service");
    }
    let Some(body) = unhex(&ask.body).filter(|b| b.len() <= MAX_BODY) else { return refuse(StatusCode::BAD_REQUEST, "bad body") };
    if !limits.take(ask.id, Instant::now()) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "too many");
    }
    let Ok(one) = limits.at_once.clone().try_acquire_owned() else { return refuse(StatusCode::SERVICE_UNAVAILABLE, "busy") };
    // The service's answer as it is, in ours: 0 when it was not reached.
    // The place among those at once goes with the request itself: it runs on when who asked hangs up.
    let asking = move || {
        let _one = one;
        ask_service(&ask, &body)
    };
    let (status, after) = tokio::task::spawn_blocking(asking).await.unwrap_or((0, None));
    answer(StatusCode::OK, format!("{{\"status\":{status},\"retry_after\":{}}}", after.map_or("null".into(), |s| s.to_string())))
}

fn ask_service(ask: &Ask, body: &[u8]) -> (u16, Option<u32>) {
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).max_redirects(0).https_only(true).http_status_as_error(false).build();
    let sent = ureq::Agent::from(config)
        .post(&ask.endpoint)
        .header("Authorization", &ask.authorization)
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("TTL", ask.ttl.min(MAX_TTL).to_string())
        .header("Urgency", "high")
        .send(body);
    match sent {
        Ok(r) => (r.status().as_u16(), r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok())),
        Err(_) => (0, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_has_so_many_a_minute() {
        let l = Limits { minutes: Mutex::default(), at_once: Arc::new(Semaphore::new(1)) };
        let t = Instant::now();
        assert!((0..PER_MINUTE).all(|_| l.take(1, t)));
        assert!(!l.take(1, t) && l.take(2, t), "each their own");
        assert!(l.take(1, t + Duration::from_secs(60)));
    }

    #[test]
    fn hex_only() {
        assert_eq!(unhex("00fF"), Some(vec![0, 255]));
        assert_eq!((unhex("0"), unhex("zz"), unhex("її")), (None, None, None));
    }
}
