//! One picture of a stream before it is watched: who points at a streamer asks for it over the
//! chat link (`chat::Engine::ask_still`), and the streamer's app takes it of just what is streamed
//! (`media::still`). One picture serves everybody who asks for half a minute; nobody asks:
//! nothing is taken. Who only looks at it is no viewer.

use crate::{chats, queue, App};
use base64::Engine as _;
use media::config::Source;
use media::host::Host;
use media::still::{Still, HEIGHT, WIDTH};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// A picture is taken, and asked for, no more often than this. The next one takes its place.
const KEEP: Duration = Duration::from_secs(30);
/// Where none could be taken (a minimized window), it is tried again after this.
const RETRY: Duration = Duration::from_secs(10);
/// The same person is asked again no sooner than this while no picture came.
const ASK_AGAIN: Duration = Duration::from_secs(4);

/// The streamer lets others see a picture of the stream (the settings).
static ALLOWED: AtomicBool = AtomicBool::new(true);

pub fn set_allowed(on: bool) {
    ALLOWED.store(on, Ordering::SeqCst);
}

/// Ours as last taken.
struct Taken {
    host: Weak<Host>,
    source: Source,
    at: Instant,
    /// The JPEG in base64. None: there was none to take.
    picture: Option<String>,
    /// Who got it, and when.
    sent: HashMap<u64, Instant>,
}

impl Taken {
    /// Still good for another who asks: of this stream, as it is now.
    fn serves(&self, host: &Arc<Host>) -> bool {
        self.host.as_ptr() == Arc::as_ptr(host) && host.shows(&self.source) && self.fresh()
    }

    fn fresh(&self) -> bool {
        self.at.elapsed() < if self.picture.is_some() { KEEP } else { RETRY }
    }

    /// Whether it goes to `peer` now: the same picture again only after a while (it may have been
    /// lost with its link), however often they ask.
    fn due(&mut self, peer: u64) -> bool {
        let due = self.sent.get(&peer).is_none_or(|t| t.elapsed() >= RETRY);
        if due {
            self.sent.insert(peer, Instant::now());
        }
        due
    }
}

static TAKEN: Mutex<Option<Taken>> = Mutex::new(None);

/// A member of `room` asks for a picture of our stream. One after the other, in a queue of their
/// own: taking one lasts half a second.
pub(crate) fn asked(room: &str, peer: u64) {
    let room = room.to_string();
    queue::add(queue::Group::Still, move || {
        if let Some(app) = crate::dm_direct::app() {
            answer(&app, &room, peer);
        }
    });
}

fn answer(app: &App, room: &str, peer: u64) {
    let Some(s) = crate::live_session(app).filter(|s| s.room == room) else { return };
    let Some(host) = s.host() else { return };
    // Only who could press "Watch" and see it.
    let may = || ALLOWED.load(Ordering::SeqCst) && s.chat().is_some_and(|c| c.stream_ways().iter().any(|(id, ok)| *id == peer && *ok));
    if !may() {
        return;
    }
    // (Not held while a picture is taken; nobody else takes one: the queue.)
    let kept = TAKEN.lock().unwrap().take().filter(|t| t.serves(&host));
    let mut t = kept.unwrap_or_else(|| {
        // Counted from before: it is never newer than it says.
        let at = Instant::now();
        let source = host.source();
        let picture = host.still().and_then(|(source, still)| Ok((source, jpeg(&still, chat::MAX_STILL).ok_or("it does not fit")?)));
        match &picture {
            Ok((_, j)) => eprintln!("still: taken in {} ms, {} KB", at.elapsed().as_millis(), j.len() * 3 / 4 / 1024),
            Err(e) => eprintln!("still: none: {e}"),
        }
        let (source, picture) = picture.map_or((source, None), |(s, j)| (s, Some(j)));
        Taken { host: Arc::downgrade(&host), source, at, picture, sent: HashMap::new() }
    });
    // Turned off, or the source changed, while it was taken: it does not go out.
    if t.picture.is_some() && may() && host.shows(&t.source) && t.due(peer) {
        chats::send_still(room, peer, t.at.elapsed().as_millis() as u64, t.picture.as_deref().unwrap_or_default());
    }
    *TAKEN.lock().unwrap() = Some(t);
}

/// As a JPEG in base64, at most `most` long: a busy picture gets a lower quality.
fn jpeg(still: &Still, most: usize) -> Option<String> {
    let rgb: Vec<u8> = still.0.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    [80, 55, 25].into_iter().find_map(|quality| {
        let mut out = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode(&rgb, WIDTH, HEIGHT, image::ExtendedColorType::Rgb8).ok()?;
        let b = base64::engine::general_purpose::STANDARD.encode(out);
        (b.len() <= most).then_some(b)
    })
}

/// A picture of someone's stream, to draw.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// BGRA rows.
    pub pixels: Vec<u8>,
    taken: Instant,
}

impl Picture {
    pub fn age(&self) -> Duration {
        self.taken.elapsed()
    }
}

#[derive(Default)]
struct Theirs {
    asked: Option<Instant>,
    picture: Option<Arc<Picture>>,
}

/// Others' pictures, by room and member.
static THEIRS: Mutex<Option<HashMap<(String, u64), Theirs>>> = Mutex::new(None);

fn theirs<R>(f: impl FnOnce(&mut HashMap<(String, u64), Theirs>) -> R) -> R {
    f(THEIRS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// The picture of `streamer`'s stream in the open room, if one is here and not older than half a
/// minute; otherwise asks for it, and it is here some half a second later. Never, when their app
/// is an older one, or they do not share it. Not on the UI thread: it sends.
pub fn picture(app: &App, streamer: u64) -> Option<Arc<Picture>> {
    let room = app.session.lock().unwrap().as_ref()?.room.clone();
    let ask = theirs(|all| {
        // What is out of date goes, whoever's it is.
        all.retain(|_, t| {
            t.picture.take_if(|p| p.age() >= KEEP);
            t.picture.is_some() || t.asked.is_some_and(|a| a.elapsed() < ASK_AGAIN)
        });
        let t = all.entry((room.clone(), streamer)).or_default();
        if let Some(p) = &t.picture {
            return Err(p.clone());
        }
        let first = t.asked.is_none_or(|a| a.elapsed() >= ASK_AGAIN);
        if first {
            t.asked = Some(Instant::now());
        }
        Ok(first)
    });
    match ask {
        Err(p) => return Some(p),
        Ok(true) => chats::ask_still(&room, streamer),
        Ok(false) => {}
    }
    None
}

/// Who streams in `room` now: a picture of a stream that ended is not shown for the next one.
pub(crate) fn live(room: &str, live: &HashSet<u64>) {
    theirs(|all| all.retain(|(r, id), _| r != room || live.contains(id)));
}

/// It came.
pub(crate) fn came(room: &str, peer: u64, ms: u64, jpeg: &str) {
    // From another's app: a decoder that panics on it costs the picture only.
    let Ok(Some((width, height, pixels))) = std::panic::catch_unwind(|| unpack(jpeg)) else {
        return eprintln!("still: a picture that cannot be shown");
    };
    let taken = Instant::now().checked_sub(Duration::from_millis(ms.min(KEEP.as_millis() as u64))).unwrap_or_else(Instant::now);
    theirs(|all| {
        let t = all.entry((room.to_string(), peer)).or_default();
        t.picture = Some(Arc::new(Picture { width, height, pixels, taken }));
    });
}

/// A JPEG of just our own size: nothing bigger is unpacked.
fn unpack(b64: &str) -> Option<(u32, u32, Vec<u8>)> {
    use image::ImageDecoder as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let d = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    if d.dimensions() != (WIDTH, HEIGHT) {
        return None;
    }
    let rgb = image::DynamicImage::from_decoder(d).ok()?.into_rgb8();
    Some((WIDTH, HEIGHT, rgb.pixels().flat_map(|p| [p[2], p[1], p[0], 255]).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture_of(f: impl Fn(u32, u32) -> [u8; 3]) -> Still {
        Still((0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))).flat_map(|(x, y)| { let [r, g, b] = f(x, y); [b, g, r, 255] }).collect())
    }

    #[test]
    fn a_picture_arrives_as_it_was() {
        // Red left, blue right, green at the bottom: neither turned nor its colours swapped.
        let s = picture_of(|x, y| if y >= 90 { [0, 200, 0] } else if x < 160 { [200, 0, 0] } else { [0, 0, 200] });
        let (w, h, px) = unpack(&jpeg(&s, chat::MAX_STILL).unwrap()).unwrap();
        assert_eq!((w, h), (WIDTH, HEIGHT));
        for (x, y) in [(40, 40), (280, 40), (40, 140)] {
            let i = (y * WIDTH + x) as usize * 4;
            assert!(px[i..i + 4].iter().zip(&s.0[i..i + 4]).all(|(a, b)| a.abs_diff(*b) < 12), "{x},{y}: {:?}", &px[i..i + 4]);
        }
    }

    /// The hardest picture there is (noise) still fits in a frame, or is not sent.
    #[test]
    fn it_fits_in_a_frame() {
        let mut n = 1u32;
        let noise = Still((0..WIDTH * HEIGHT * 4).map(|_| { n ^= n << 13; n ^= n >> 17; n ^= n << 5; n as u8 }).collect());
        assert!(jpeg(&noise, chat::MAX_STILL).is_some_and(|j| j.len() <= chat::MAX_STILL));
        assert_eq!(jpeg(&noise, 1000), None);
    }

    #[test]
    fn what_is_not_our_picture_is_not_unpacked() {
        let mut big = vec![];
        image::codecs::jpeg::JpegEncoder::new(&mut big).encode(&vec![0; 4000 * 3000 * 3], 4000, 3000, image::ExtendedColorType::Rgb8).unwrap();
        for bad in [base64::engine::general_purpose::STANDARD.encode(big), "/9j/4AAQ".into(), "%".into(), String::new()] {
            assert!(unpack(&bad).is_none());
        }
    }

    /// Ours is taken again after half a minute, sooner where there was none, and the same one does
    /// not go to the same person each time they ask.
    #[test]
    fn ours_serves_half_a_minute() {
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        let mut t = Taken { host: Weak::new(), source: Source::Bars, at: ago(15), picture: Some("x".into()), sent: HashMap::new() };
        assert!(t.fresh());
        assert!(t.due(1) && !t.due(1) && t.due(2));
        t.sent.insert(1, ago(15));
        assert!(t.due(1), "it may have been lost");
        t.at = ago(40);
        assert!(!t.fresh());
        (t.at, t.picture) = (ago(3), None);
        assert!(t.fresh());
        t.at = ago(15);
        assert!(!t.fresh());
    }

    #[test]
    fn a_picture_goes_with_its_stream() {
        let j = jpeg(&picture_of(|_, _| [9, 9, 9]), chat::MAX_STILL).unwrap();
        for (room, id) in [("stills-live", 1), ("stills-live", 2), ("stills-other", 1)] {
            came(room, id, 0, &j);
        }
        // As the room says who streams (its events, a direct connection's too).
        let peers = |ids: &[u64]| media::session::Event::Peers(ids.iter().map(|id| protocol::PeerInfo { id: *id, name: String::new(), streaming: true, hidden: false, meets_hidden: false, about: None }).collect());
        crate::event_cue(&App::default(), "stills-live", &peers(&[2]), &mut crate::Heard::default(), false);
        let here = |room: &str, id| theirs(|t| t.contains_key(&(room.to_string(), id)));
        assert_eq!((here("stills-live", 1), here("stills-live", 2), here("stills-other", 1)), (false, true, true));
    }

    #[test]
    fn a_picture_is_kept_half_a_minute() {
        let j = jpeg(&picture_of(|_, _| [9, 9, 9]), chat::MAX_STILL).unwrap();
        let app = App::default();
        came("stills-test", 5, 1_000, &j);
        let age = theirs(|t| t[&("stills-test".to_string(), 5)].picture.as_ref().unwrap().age());
        assert!((Duration::from_secs(1)..Duration::from_secs(20)).contains(&age), "{age:?}");
        // In no room: none, and nothing is asked.
        assert!(picture(&app, 5).is_none());
        // One that says it is older than any may be is out of date at once.
        came("stills-test", 6, u64::MAX, &j);
        assert!(theirs(|t| t[&("stills-test".to_string(), 6)].picture.as_ref().unwrap().age()) >= KEEP);
    }
}
