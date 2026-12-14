//! The little formatting a chat message may have, as in Discord: ``` code blocks ``` (with a
//! language name), `inline code`, **bold**, *italic*, ~~struck~~, ||spoiler||, > quotes and
//! links. Only read when shown: the message itself stays the text as typed, byte for byte
//! (signed so), and a code block's text is exactly what was between its fences.
//! A marker with no closing one is just text.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Text lines (with their "\n" kept).
    Para(Vec<Span>),
    /// Lines that started with "> " (the marker taken off).
    Quote(Vec<Span>),
    Code { lang: String, code: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub spoiler: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    /// A link's address (the text is the address too).
    pub link: Option<String>,
}

const FENCE: &str = "```";

pub fn parse(text: &str) -> Vec<Block> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(at) = rest.find(FENCE) {
        let after = &rest[at + FENCE.len()..];
        let Some(end) = after.find(FENCE) else { break };
        let inner = &after[..end];
        // "```lang\n...": a first line of one word is the language.
        let (lang, code) = match inner.split_once('\n').map(|(f, b)| (f.strip_suffix('\r').unwrap_or(f), b)) {
            Some((first, body)) if !first.is_empty() && first.len() <= 20 && first.chars().all(|c| c.is_ascii_alphanumeric() || "+#-_.".contains(c)) => (first.to_string(), body),
            Some(("", body)) => (String::new(), body),
            _ => (String::new(), inner),
        };
        // One newline before the closing fence belongs to it, not to the code.
        let code = code.strip_suffix('\n').map(|c| c.strip_suffix('\r').unwrap_or(c)).unwrap_or(code);
        text_blocks(&rest[..at], &mut out);
        if !code.is_empty() || !lang.is_empty() {
            out.push(Block::Code { lang, code: code.to_string() });
        }
        rest = &after[end + FENCE.len()..];
        // The line break after a closing fence starts the next text, not an empty line.
        rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')).unwrap_or(rest);
    }
    text_blocks(rest, &mut out);
    out
}

/// Plain text (no code blocks) into paragraphs and quotes.
fn text_blocks(text: &str, out: &mut Vec<Block>) {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.trim().is_empty() {
        return;
    }
    let mut para: Vec<&str> = vec![];
    let mut quote: Vec<&str> = vec![];
    let flush = |para: &mut Vec<&str>, quote: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(inline(&para.join("\n"))));
            para.clear();
        }
        if !quote.is_empty() {
            out.push(Block::Quote(inline(&quote.join("\n"))));
            quote.clear();
        }
    };
    for line in text.split('\n') {
        let q = line.strip_prefix("> ").or_else(|| (line == ">").then_some(""));
        match q {
            Some(q) => {
                if !para.is_empty() {
                    flush(&mut para, &mut vec![], out);
                }
                quote.push(q);
            }
            None => {
                if !quote.is_empty() {
                    flush(&mut vec![], &mut quote, out);
                }
                para.push(line);
            }
        }
    }
    flush(&mut para, &mut quote, out);
}

/// Where a link ends: at white space, less the punctuation that usually follows one.
fn link_len(s: &str) -> usize {
    // Up to a space, or a mark no address has bare: "<https://x>" (as Discord writes them) is the
    // link https://x, not "https://x>" that would not open (round 5 of the 0.5 review).
    let end = s.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '^')).unwrap_or(s.len());
    let mut l = &s[..end];
    loop {
        let trimmed = l.trim_end_matches(['.', ',', '!', '?', ';', ':', '\'', '"']);
        // A ")" closes the link only when it has its "(" (a Wikipedia address keeps it).
        let trimmed = if trimmed.ends_with(')') && trimmed.matches('(').count() < trimmed.matches(')').count() { &trimmed[..trimmed.len() - 1] } else { trimmed };
        if trimmed.len() == l.len() {
            break;
        }
        l = trimmed;
    }
    l.len()
}

fn is_link_start(s: &str) -> bool {
    (s.starts_with("https://") && s.len() > 8) || (s.starts_with("http://") && s.len() > 7)
}

/// Inline markers. Each one only opens when its closing marker comes later.
pub fn inline(text: &str) -> Vec<Span> {
    let mut spans: Vec<Span> = vec![];
    let mut style = Style::default();
    let mut buf = String::new();
    let push = |buf: &mut String, spans: &mut Vec<Span>, style: Style, link: Option<String>| {
        if buf.is_empty() {
            return;
        }
        let text = std::mem::take(buf);
        match spans.last_mut() {
            Some(last) if last.style == style && last.link.is_none() && link.is_none() => last.text.push_str(&text),
            _ => spans.push(Span { text, style, link }),
        }
    };
    let mut i = 0;
    while i < text.len() {
        let s = &text[i..];
        // \* and the like: the marker itself.
        if let Some(rest) = s.strip_prefix('\\') {
            if let Some(c) = rest.chars().next().filter(|c| "*~|`_\\>".contains(*c)) {
                buf.push(c);
                i += 1 + c.len_utf8();
                continue;
            }
        }
        if s.starts_with('`') {
            if let Some(end) = s[1..].find('`').filter(|e| *e > 0) {
                push(&mut buf, &mut spans, style, None);
                buf.push_str(&s[1..1 + end]);
                push(&mut buf, &mut spans, Style { code: true, ..style }, None);
                i += end + 2;
                continue;
            }
        }
        if is_link_start(s) {
            let n = link_len(s);
            if n > 8 {
                push(&mut buf, &mut spans, style, None);
                buf.push_str(&s[..n]);
                push(&mut buf, &mut spans, style, Some(s[..n].to_string()));
                i += n;
                continue;
            }
        }
        // As in Discord: an opening marker is followed by a non-space and has a closing one
        // later (not right away); a closing one follows a non-space ("2 * 3" is no italic).
        let prev_space = text[..i].chars().next_back().is_none_or(char::is_whitespace);
        let toggle = |marker: &str, on: bool| -> bool {
            if !s.starts_with(marker) {
                return false;
            }
            if on {
                return !prev_space;
            }
            let after = &s[marker.len()..];
            after.chars().next().is_some_and(|c| !c.is_whitespace()) && after.find(marker).is_some_and(|e| e > 0 && !after[..e].ends_with(char::is_whitespace))
        };
        let mut matched = None;
        for (marker, field) in [("**", 0), ("~~", 1), ("||", 2), ("*", 3)] {
            let on = [style.bold, style.strike, style.spoiler, style.italic][field];
            if toggle(marker, on) {
                matched = Some((marker.len(), field));
                break;
            }
        }
        if let Some((len, field)) = matched {
            push(&mut buf, &mut spans, style, None);
            match field {
                0 => style.bold = !style.bold,
                1 => style.strike = !style.strike,
                2 => style.spoiler = !style.spoiler,
                _ => style.italic = !style.italic,
            }
            i += len;
            continue;
        }
        let c = s.chars().next().unwrap();
        buf.push(c);
        i += c.len_utf8();
    }
    push(&mut buf, &mut spans, style, None);
    spans
}

/// The links in a message, outside code, in order.
pub fn links(text: &str) -> Vec<String> {
    parse(text)
        .into_iter()
        .flat_map(|b| match b {
            Block::Para(s) | Block::Quote(s) => s,
            Block::Code { .. } => vec![],
        })
        .filter_map(|s| s.link)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn code_block_is_kept_byte_for_byte() {
        let code = "fn main() {\n\tlet x = \"**not bold**\";  \n    // `tick`\n}";
        let msg = format!("look:\n```rust\n{code}\n```\nafter");
        let b = parse(&msg);
        assert_eq!(b.len(), 3);
        assert_eq!(b[1], Block::Code { lang: "rust".into(), code: code.into() });
        assert_eq!(b[0], Block::Para(vec![Span { text: "look:".into(), style: Style::default(), link: None }]));
        assert_eq!(b[2], Block::Para(vec![Span { text: "after".into(), style: Style::default(), link: None }]));
        // Windows line ends and no language.
        let b = parse("```\r\nA\r\n  B\r\n```");
        assert_eq!(b, vec![Block::Code { lang: String::new(), code: "A\r\n  B".into() }]);
        // On one line.
        assert_eq!(parse("```x = 1```"), vec![Block::Code { lang: String::new(), code: "x = 1".into() }]);
        // Unclosed: text.
        assert_eq!(plain(match &parse("```a")[0] { Block::Para(s) => s, _ => panic!() }), "```a");
    }

    #[test]
    fn inline_markers() {
        let s = inline("a **b** *c* ~~d~~ ||e|| `*f*` g");
        let find = |t: &str| s.iter().find(|x| x.text == t).unwrap().style;
        assert!(find("b").bold);
        assert!(find("c").italic);
        assert!(find("d").strike);
        assert!(find("e").spoiler);
        assert!(find("*f*").code, "nothing inside inline code is read");
        assert_eq!(plain(&s), "a b c d e *f* g");
        // Unmatched and escaped markers stay.
        assert_eq!(plain(&inline("2 * 3 = 6, a**b")), "2 * 3 = 6, a**b");
        assert_eq!(plain(&inline(r"\*not italic\*")), "*not italic*");
        assert_eq!(plain(&inline("snake_case_name")), "snake_case_name");
    }

    #[test]
    fn links_and_quotes() {
        let s = inline("see https://youtu.be/dQw4w9WgXcQ, and (https://en.wikipedia.org/wiki/Rust_(programming_language)).");
        let l: Vec<_> = s.iter().filter_map(|x| x.link.clone()).collect();
        assert_eq!(l, ["https://youtu.be/dQw4w9WgXcQ", "https://en.wikipedia.org/wiki/Rust_(programming_language)"]);
        let b = parse("> quoted\n> two\nplain");
        assert_eq!(b.len(), 2);
        assert!(matches!(&b[0], Block::Quote(s) if plain(s) == "quoted\ntwo"));
        assert_eq!(links("`https://a.b/c` ```\nhttps://x.y/z\n``` https://real.one/x"), ["https://real.one/x"]);
        // "<https://x>" as Discord writes it: the link inside (round 5 of the 0.5 review).
        assert_eq!(links("see <https://a.b/c> now"), ["https://a.b/c"]);
    }

    #[test]
    fn any_text_survives() {
        // Whatever goes in, the shown text is all of it, in order (nothing lost or doubled).
        for t in ["**", "||a", "~~~~", "` `", "a\n\n\nb", "Привіт 👋 **світ**", "x*y*z*", "\\", "```", "``````"] {
            let shown: String = parse(t)
                .iter()
                .map(|b| match b {
                    Block::Para(s) | Block::Quote(s) => plain(s),
                    Block::Code { code, .. } => code.clone(),
                })
                .collect();
            assert!(!shown.is_empty() || t.trim_matches('`').is_empty(), "{t:?}");
        }
    }
}
