//! The push services of the browsers there are: a notification for a phone goes to one of them
//! only. An address comes from another member (or, at the server, from a client): with any host
//! taken, it could make this machine ask any other for something.

/// The services' hosts: Chrome and the others made of it, Safari, Firefox, Edge.
const HOSTS: [&str; 4] = ["fcm.googleapis.com", "push.apple.com", "push.services.mozilla.com", "notify.windows.com"];

/// The longest address of a subscription taken.
const MAX_ENDPOINT: usize = 1024;

/// "https://<host>" of a push address when it is one of the services': also what a request to
/// it is signed for (RFC 8292). None: not one of them.
pub fn origin(endpoint: &str) -> Option<&str> {
    if endpoint.len() > MAX_ENDPOINT || !endpoint.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return None;
    }
    let rest = endpoint.strip_prefix("https://")?;
    // A port or a user name in it would be in `host`, and match none.
    let host = &rest[..rest.find(['/', '?', '#'])?];
    let ours = HOSTS.iter().any(|h| host == *h || host.strip_suffix(h).is_some_and(|sub| sub.ends_with('.') && sub.len() > 1));
    ours.then(|| &endpoint[.."https://".len() + host.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_push_services() {
        assert_eq!(origin("https://web.push.apple.com/QGx"), Some("https://web.push.apple.com"));
        assert_eq!(origin("https://fcm.googleapis.com/fcm/send/a:b"), Some("https://fcm.googleapis.com"));
        for bad in [
            "http://web.push.apple.com/x",
            "https://example.com/web.push.apple.com/",
            "https://evilpush.apple.com/x",
            "https://push.apple.com.example.com/x",
            "https://web.push.apple.com:8080/x",
            "https://web.push.apple.com@127.0.0.1/x",
            "https://127.0.0.1#.push.apple.com/x",
            "https://127.0.0.1\\.push.apple.com/x",
            "https://web.push.apple.com/a b",
            "https://.push.apple.com/x",
            "https://web.push.apple.com",
        ] {
            assert_eq!(origin(bad), None, "{bad}");
        }
    }
}
