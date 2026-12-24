//! Takes notifications for members' phones (`chat::push`) to the push services, one at a time on
//! a thread of its own.

use chat::push::{Job, Outcome};
use chat::Engine;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

/// The engine's notifications go out from now on.
pub fn attach(engine: &Arc<Engine>) {
    type Work = (Weak<Engine>, Job);
    static WORK: OnceLock<Sender<Work>> = OnceLock::new();
    let work = WORK.get_or_init(|| {
        let (tx, rx) = channel::<Work>();
        let started = std::thread::Builder::new().name("push".into()).spawn(move || {
            let agent = agent();
            for (engine, job) in rx {
                let Some(engine) = engine.upgrade() else { continue };
                engine.pushed(&job.key, &job.device, send(&agent, &job));
            }
        });
        if let Err(e) = started {
            eprintln!("push: no thread, no notifications: {e}");
        }
        tx
    });
    let weak = Arc::downgrade(engine);
    engine.set_pusher(move |job| {
        let _ = work.send((weak.clone(), job));
    });
}

fn agent() -> ureq::Agent {
    // Never where a service would send it on to: only the services' own hosts are asked.
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).max_redirects(0).https_only(true).http_status_as_error(false).build().into()
}

/// The log names neither the phone nor whose it is.
fn send(agent: &ureq::Agent, job: &Job) -> Outcome {
    let (authorization, body) = match job.request() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("push: a notification was not made: {e}");
            return Outcome::Refused;
        }
    };
    let answer = agent
        .post(&job.to.endpoint)
        .header("Authorization", authorization)
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("TTL", job.ttl.to_string())
        .header("Urgency", "high")
        .send(&body[..]);
    let (status, after) = match &answer {
        Ok(r) => (r.status().as_u16(), r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok())),
        Err(e) => {
            eprintln!("push: the service was not reached: {e}");
            (0, None)
        }
    };
    let outcome = Outcome::of(status, after);
    if outcome == Outcome::Sent {
        eprintln!("push: the service took a notification ({status})");
    } else if status != 0 {
        eprintln!("push: the service answered {status}");
    }
    outcome
}
