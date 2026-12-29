//! Many rooms over one WebSocket. A browser opens one WebSocket to a server at a time (RFC 6455,
//! 4.1), so a page in five rooms waited for five handshakes, one after another.
//!
//! A client that can do this asks for `/ws?many=1`; an older server takes that for `/ws`. One that
//! knows it says `HELLO` before anything else, and from then on each text frame goes to one of the
//! connection's lines: `"<line> <json>"`, or the JSON alone for line 0. A line is what a connection
//! of its own would be: `Join` first, then the rest of it, with a place and limits of its own. A frame
//! with only the line's number closes it, from either side. A number is used once, and each new one is
//! higher than those before.
//!
//! So a client may send its first room's `Join` at once, as to any server, and the other rooms' when
//! `HELLO` comes. When anything else comes first the server is an older one, and that connection is
//! for the first room alone.

/// In the address's query.
pub const ASK: &str = "many=1";
pub const HELLO: &str = r#"{"type":"many"}"#;
/// Lines open at once on one connection; one more is closed as soon as it is opened.
pub const MAX_LINES: usize = 32;

/// A text frame as the line it is for and the message; no message: the line is closed. None: not a frame of ours.
pub fn read(text: &str) -> Option<(u32, Option<&str>)> {
    if text.starts_with('{') {
        return Some((0, Some(text)));
    }
    let (line, message) = text.split_once(' ').map_or((text, None), |(l, m)| (l, Some(m)));
    if !line.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((line.parse().ok()?, message))
}

/// `message` for `line`; `read` turns it back.
pub fn write(line: u32, message: &str) -> String {
    if line == 0 { message.into() } else { format!("{line} {message}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_names_its_line() {
        for line in [0, 1, 31, u32::MAX] {
            assert_eq!(read(&write(line, r#"{"type":"alive"}"#)), Some((line, Some(r#"{"type":"alive"}"#))));
            assert_eq!(read(&line.to_string()), Some((line, None)));
        }
        for bad in ["", " ", "x {}", "-1 {}", "+1 {}", "4294967296 {}"] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }
}
