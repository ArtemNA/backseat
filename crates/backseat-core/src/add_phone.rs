//! "Add a phone": a QR code on the screen, read by the web app on the phone, that then gets this
//! profile (`chat::handover`) and the saved rooms.

use crate::{devices, profile, App};
use chat::handover::{Giver, Invite, Link};
pub use chat::handover::{Step, GOOD_FOR};
use media::chat::ChatLinks;
use media::session::{Event, Session};
use protocol::temp::OWNER_ONLY;
use std::sync::{Arc, Weak};
use std::time::Duration;

struct Files(Weak<ChatLinks>);

impl Link for Files {
    fn send_data(&self, peer: u64, data: Vec<u8>) -> bool {
        self.0.upgrade().is_some_and(|l| l.send_data(peer, data))
    }
    fn buffered(&self, peer: u64) -> Option<u64> {
        self.0.upgrade()?.buffered(peer)
    }
}

/// One code shown. Dropped, it is over.
pub struct Adding {
    /// What the QR code says: a secret until it is over.
    pub text: String,
    giver: Arc<Giver>,
}

impl Adding {
    pub fn step(&self) -> Step {
        self.giver.step()
    }

    pub fn answer(&self, yes: bool) {
        self.giver.answer(yes);
    }
}

/// The server a phone meets us on: the open room's, else a saved room's.
fn server(app: &App) -> Option<String> {
    if let Some(b) = crate::built_in() {
        return Some(b.into());
    }
    let open = app.joined.lock().unwrap().as_ref().and_then(|k| k.split('|').next().map(String::from));
    open.or_else(|| app.kept.lock().unwrap().first().map(|k| k.server.clone())).filter(|s| !s.is_empty())
}

/// Joins the room of a new code; "not-allowed": the server opens only its owner's rooms, and is
/// older than this or knows none of ours. Off the UI's thread: the server may take a while to
/// answer.
pub fn start(app: &App, history: bool) -> Result<Adding, String> {
    let invite = Invite::new(&server(app).ok_or("no-server")?)?;
    let pass = devices::rooms_on(app, &invite.server);
    let (session, events) = Session::join_service(&invite.server, &invite.room(), "pc", pass).map_err(|e| if e.ends_with(OWNER_ONLY) { "not-allowed".into() } else { e })?;
    let Some(links) = session.start_chat(media::config::IceConfig::default()) else { return Err("no links".into()) };
    let giver = Giver::new(invite.clone(), Files(Arc::downgrade(&links)), move || profile::for_phone(history));
    let g = Arc::downgrade(&giver);
    links.on_text(move |peer, text| {
        if let Some(g) = g.upgrade() {
            g.on_text(peer, &text);
        }
    });
    let g = Arc::downgrade(&giver);
    std::thread::spawn(move || {
        // `session` and `links` live here, until it is over or nobody looks at it any more.
        while g.upgrade().is_some_and(|g| !g.over()) && !session.left() {
            std::thread::sleep(Duration::from_millis(200));
            // The server is gone for good: nobody new can come with this code.
            if events.try_iter().any(|e| matches!(e, Event::Lost)) {
                if let Some(g) = g.upgrade() {
                    g.nobody_comes("lost");
                }
            }
        }
        if g.upgrade().is_some_and(|g| g.step() == Step::Done) {
            devices::mark();
        }
        drop(links);
        session.leave_and_wait(Duration::from_secs(1));
    });
    Ok(Adding { text: invite.text(), giver })
}
