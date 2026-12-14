//! A link's preview for a chat message, fetched by the sender when it sends: a YouTube video's
//! title and picture (its oEmbed), or another page's OpenGraph title, text and picture. Only
//! http(s); a few seconds at most; a picture too big to carry is left out.
//!
//! STREAMER_DEBUG_OEMBED=<url>: YouTube's oEmbed asked there instead (tests, no internet).

use chat::Embed;
use std::time::Duration;

const PAGE_LIMIT: u64 = 1_000_000;
/// The picture's most bytes before base64 (`chat::model::MAX_THUMB` after it).
const THUMB_LIMIT: u64 = 29_000;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(4))).http_status_as_error(true).user_agent("Mozilla/5.0 (compatible; Backseat link preview)").build().into()
}

fn get_text(url: &str) -> Option<String> {
    let mut r = agent().get(url).call().ok()?;
    r.body_mut().with_config().limit(PAGE_LIMIT).read_to_string().ok()
}

fn get_thumb(url: &str) -> Option<String> {
    use base64::Engine as _;
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return None;
    }
    let mut r = agent().get(url).call().ok()?;
    let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if !(ct.starts_with("image/jpeg") || ct.starts_with("image/png")) {
        return None;
    }
    // Over the limit: no picture (reading stops there).
    let bytes = r.body_mut().with_config().limit(THUMB_LIMIT).read_to_vec().ok()?;
    // A PNG or a JPEG by what is inside too: others take only those (`chat::model::thumb_kind_ok`).
    let b = base64::engine::general_purpose::STANDARD.encode(bytes);
    chat::model::thumb_kind_ok(&b).then_some(b)
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    // A backslash ends the host too, as browsers read http(s) links ("evil.example\@youtube.com"
    // goes to evil.example: round 3 of the 0.5 review).
    let h = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    h.rsplit_once('@').map_or(h, |(_, h)| h).split(':').next().unwrap_or("")
}

/// The host a web link goes to, as a browser reads it (for a preview card: round 4 of the
/// 0.5 review: the site line was whatever the sender wrote).
pub fn link_host(url: &str) -> String {
    host(url).to_ascii_lowercase()
}

pub fn is_youtube(url: &str) -> bool {
    let h = host(url).to_ascii_lowercase();
    let h = h.strip_prefix("www.").or_else(|| h.strip_prefix("m.")).or_else(|| h.strip_prefix("music.")).unwrap_or(&h).to_string();
    h == "youtube.com" || h == "youtu.be"
}

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

/// The preview of `url`, or None (not a page, nothing to show, too slow).
pub fn fetch(url: &str) -> Option<Embed> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return None;
    }
    if is_youtube(url) {
        let base = std::env::var("STREAMER_DEBUG_OEMBED").unwrap_or_else(|_| "https://www.youtube.com/oembed".into());
        let j: serde_json::Value = serde_json::from_str(&get_text(&format!("{base}?format=json&url={}", enc(url)))?).ok()?;
        let title = j.get("title")?.as_str()?;
        let author = j.get("author_name").and_then(|v| v.as_str()).unwrap_or("");
        // The smaller picture fits a message (hqdefault is 480x360, mqdefault 320x180).
        let thumb = j.get("thumbnail_url").and_then(|v| v.as_str()).map(|t| t.replace("/hqdefault.", "/mqdefault.")).and_then(|t| get_thumb(&t));
        return Some(Embed { url: url.into(), site: "YouTube".into(), title: clip(title, 300), description: clip(author, 400), thumb });
    }
    let html = get_text(url)?;
    let head = &html[..html.find("</head>").unwrap_or(html.len()).min(html.len())];
    let title = meta(head, "og:title").or_else(|| meta(head, "twitter:title")).or_else(|| tag_text(head, "title"))?;
    let site = meta(head, "og:site_name").unwrap_or_else(|| host(url).trim_start_matches("www.").to_string());
    let description = meta(head, "og:description").or_else(|| meta(head, "description")).unwrap_or_default();
    let thumb = meta(head, "og:image").or_else(|| meta(head, "twitter:image")).map(|i| absolute(url, &i)).and_then(|i| get_thumb(&i));
    Some(Embed { url: url.into(), site: clip(&site, 64), title: clip(&title, 300), description: clip(&description, 400), thumb })
}

fn absolute(page: &str, link: &str) -> String {
    if link.starts_with("http://") || link.starts_with("https://") {
        link.into()
    } else if let Some(rest) = link.strip_prefix("//") {
        format!("https://{rest}")
    } else if link.starts_with('/') {
        let scheme = page.split("://").next().unwrap_or("https");
        format!("{scheme}://{}{link}", host(page))
    } else {
        link.into()
    }
}

/// `<meta property|name="key" content="...">`, in either order.
fn meta(head: &str, key: &str) -> Option<String> {
    let lower = head.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<meta") {
        let start = from + at;
        let end = start + lower[start..].find('>')?;
        let tag = &head[start..end];
        let tl = &lower[start..end];
        let named = [format!("property=\"{key}\""), format!("name=\"{key}\""), format!("property='{key}'"), format!("name='{key}'")].iter().any(|p| tl.contains(p.as_str()));
        if named {
            if let Some(v) = attr(tag, "content") {
                let v = entities(&v);
                if !v.trim().is_empty() {
                    return Some(v);
                }
            }
        }
        from = end;
    }
    None
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    for q in ['"', '\''] {
        let pat = format!("{name}={q}");
        if let Some(i) = lower.find(&pat) {
            let rest = &tag[i + pat.len()..];
            return Some(rest[..rest.find(q)?].to_string());
        }
    }
    None
}

fn tag_text(head: &str, tag: &str) -> Option<String> {
    let lower = head.to_ascii_lowercase();
    let s = lower.find(&format!("<{tag}"))?;
    let s = s + lower[s..].find('>')? + 1;
    let e = s + lower[s..].find(&format!("</{tag}>"))?;
    let t = entities(&head[s..e]);
    (!t.trim().is_empty()).then(|| t.trim().to_string())
}

fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let end = after.find(';').filter(|e| *e <= 10);
        let ent = end.map(|e| &after[1..e]);
        let ch = match ent {
            Some("amp") => Some('&'),
            Some("lt") => Some('<'),
            Some("gt") => Some('>'),
            Some("quot") => Some('"'),
            Some("apos") | Some("#39") => Some('\''),
            Some(n) if n.starts_with("#x") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
            Some(n) if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_links() {
        for u in ["https://youtu.be/abc", "https://www.youtube.com/watch?v=abc", "https://m.youtube.com/shorts/x", "http://youtube.com/watch?v=1"] {
            assert!(is_youtube(u), "{u}");
        }
        for u in ["https://notyoutube.com/x", "https://youtube.com.evil.example/x", "https://evil.example/?u=youtube.com"] {
            assert!(!is_youtube(u), "{u}");
        assert!(!is_youtube(r"https://evil.example\@youtube.com/watch?v=x"), "a backslash ends the host");
        }
    }

    #[test]
    fn opengraph() {
        let head = r#"<head><title>Plain &amp; title</title><meta content="The &quot;OG&quot; title" property="og:title"><meta name='description' content='Some text &#x27;here&#39;'></head>"#;
        assert_eq!(meta(head, "og:title").as_deref(), Some("The \"OG\" title"));
        assert_eq!(meta(head, "description").as_deref(), Some("Some text 'here'"));
        assert_eq!(tag_text(head, "title").as_deref(), Some("Plain & title"));
        assert_eq!(absolute("https://a.example/x/y", "/img.png"), "https://a.example/img.png");
        assert_eq!(enc("https://x/?a=1&b"), "https%3A%2F%2Fx%2F%3Fa%3D1%26b");
    }
}
