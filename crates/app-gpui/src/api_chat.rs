//! The chat in the local API (API.md, "Chat"): the chats with what is unread, a chat's
//! messages, sending, marking read, a private chat with someone, search. The chat lives in the
//! core, so these calls do not go through the UI thread; the window picks up what changed at
//! its next draw (as for a message that came in).

use backseat_core::api::{Reply, Request};
use backseat_core::chats::{self, MsgView};
use chat::{Search, HAS_CODE, HAS_FILE, HAS_IMAGE, HAS_LINK};
use serde_json::{json, Value};

/// Messages in one answer at most.
const MAX: usize = 200;
const DAY_MS: i64 = 24 * 3600 * 1000;

/// The calls under `/chats`; `p` is the path after it.
pub fn handle(r: &Request, get: bool, post: bool, p: &[&str], rooms: &[(String, String)]) -> Reply {
    match (get, post, p) {
        (true, _, []) => Reply::ok(list(rooms)),
        (true, _, ["messages"]) => messages(r),
        (_, true, ["send"]) => send(r),
        (_, true, ["read"]) => read(r),
        (_, true, ["dm"]) => dm(r, rooms),
        (true, _, ["search"]) => search(r),
        (true, _, _) | (_, true, _) => Reply::err(404, "no such call; see API.md"),
        _ => Reply::err(405, "use GET or POST"),
    }
}

fn message(conv: &str, m: &MsgView) -> Value {
    json!({
        "id": m.id,
        "conv": conv,
        "author": m.author,
        "name": m.name,
        "mine": m.mine,
        "ts": m.ts,
        "text": m.text,
        "files": m.files.iter().map(|f| json!({ "id": f.file_id, "name": f.name, "size": f.size, "mime": f.mime })).collect::<Vec<_>>(),
        "delivered": m.delivered,
    })
}

/// Every chat: the saved rooms' (connected ones; `rooms` is (code, label)) and the private
/// ones, with what is unread.
fn list(rooms: &[(String, String)]) -> Value {
    let unread = chats::chat_unread_rooms();
    let room_list: Vec<Value> = rooms
        .iter()
        .map(|(code, label)| json!({ "conv": chat::room_conv(code), "room": code, "label": label, "unread": unread.get(code).copied().unwrap_or(0) }))
        .collect();
    let dms: Vec<Value> = chats::chat_dms().iter().map(|d| json!({ "conv": d.conv, "key": d.key, "name": d.name, "unread": d.unread, "online_in": d.via, "history": d.history })).collect();
    json!({ "unread": unread.values().sum::<u32>() + chats::chat_unread_dms(), "rooms": room_list, "dms": dms })
}

/// The room whose chat engine carries `conv`: a room's own; for a private chat one where that
/// person is online or that tells their phone (`must_reach`), else any (its history is in one
/// store).
fn via(conv: &str, must_reach: bool) -> Result<String, Reply> {
    if let Some(code) = conv.strip_prefix("room:") {
        return Ok(code.to_string());
    }
    if chat::dm_keys(conv).is_none() {
        return Err(Reply::err(400, "\"conv\" is \"room:<code>\" or \"dm:<key>:<key>\" (GET /chats lists them)"));
    }
    match carrier(&chats::chat_dms(), conv) {
        Some(room) => Ok(room),
        // (Kept for them until we are shown: `chats::chat_waits`.)
        None if must_reach && !chats::chat_waits(conv) => Err(Reply::err(409, "that person is not online in any of your rooms now, and no phone of theirs takes notifications from you")),
        None => chats::chat_any_room().ok_or_else(|| Reply::err(409, "no room is connected")),
    }
}

/// The room that takes a message to the private chat `conv` now, if one does.
fn carrier(dms: &[chats::DmItem], conv: &str) -> Option<String> {
    dms.iter().find(|d| d.conv == conv)?.carrier()
}

fn conv_of(r: &Request) -> Result<String, Reply> {
    let body = r.opt_str("conv").map_err(|e| Reply::err(400, e))?;
    body.or_else(|| r.query.get("conv").cloned()).filter(|c| !c.is_empty()).ok_or_else(|| Reply::err(400, "\"conv\" is missing"))
}

fn messages(r: &Request) -> Reply {
    let conv = match conv_of(r) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let room = match via(&conv, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let limit = match r.query.get("limit").map(|v| v.parse::<usize>()) {
        None => 50,
        Some(Ok(n)) if (1..=MAX).contains(&n) => n,
        Some(_) => return Reply::err(400, format!("\"limit\" is 1 to {MAX}")),
    };
    let before = match r.query.get("before").map(|v| v.parse::<i64>()) {
        None => None,
        Some(Ok(t)) => Some(t),
        Some(Err(_)) => return Reply::err(400, "\"before\" is a time in ms (a message's \"ts\")"),
    };
    let msgs = chats::chat_messages_before(&room, &conv, before, limit);
    Reply::ok(json!({ "conv": conv, "messages": msgs.iter().map(|m| message(&conv, m)).collect::<Vec<_>>() }))
}

fn send(r: &Request) -> Reply {
    let conv = match conv_of(r) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let text = match r.opt_str("text") {
        Ok(Some(t)) if !t.trim().is_empty() => t,
        Ok(_) => return Reply::err(400, "\"text\" is missing or empty"),
        Err(e) => return Reply::err(400, e),
    };
    let room = match via(&conv, true) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let previews = crate::chat_ui::link_previews(&crate::settings());
    // STREAMER_DEBUG_API_CHAT_NO_SEND: answers without sending (the API gate's spoiled run).
    if std::env::var_os("STREAMER_DEBUG_API_CHAT_NO_SEND").is_some() {
        return Reply::ok(json!({ "sent": true }));
    }
    match chats::chat_send(&room, &conv, &text, previews).recv().unwrap_or_else(|_| Err("internal error".into())) {
        Ok(()) => Reply::ok(json!({ "sent": true })),
        Err(e) => Reply::err(409, not_sent(&e)),
    }
}

/// Why a message did not go (`chats::chat_send`: a `chat::SendError`'s name, or words of its
/// own), for whoever reads the answer.
fn not_sent(e: &str) -> String {
    match e {
        "NobodyOnline" => "nobody this message is for is online now, and no phone of theirs takes notifications from you".into(),
        "TooBig" => "the message is too long".into(),
        "NotAllowed" => "not a chat of yours (GET /chats lists them)".into(),
        "offline" => "this room is not connected now".into(),
        e => e.into(),
    }
}

fn read(r: &Request) -> Reply {
    let conv = match conv_of(r) {
        Ok(c) => c,
        Err(e) => return e,
    };
    chats::chat_mark_read(&conv);
    Reply::ok(json!({ "conv": conv, "unread": 0 }))
}

/// The private chat with someone online in a room: by "name" (or "key"), in "room" (else any
/// connected room).
fn dm(r: &Request, rooms: &[(String, String)]) -> Reply {
    let (name, key, room) = match (r.opt_str("name"), r.opt_str("key"), r.opt_str("room")) {
        (Ok(n), Ok(k), Ok(rm)) => (n, k, rm),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return Reply::err(400, e),
    };
    if name.is_none() && key.is_none() {
        return Reply::err(400, "\"name\" or \"key\" is missing");
    }
    let codes: Vec<String> = match room {
        Some(c) => vec![c],
        None => rooms.iter().map(|(c, _)| c.clone()).collect(),
    };
    let found = codes.iter().flat_map(|c| chats::chat_peers(c)).find(|(_, k, n)| key.as_deref().map_or(true, |x| x == k) && name.as_deref().map_or(true, |x| x == n));
    match found.and_then(|(_, k, n)| chats::chat_dm(&k).map(|c| (c, k, n))) {
        Some((conv, k, n)) => Reply::ok(json!({ "conv": conv, "key": k, "name": n })),
        None => Reply::err(404, "nobody by that name or key online in the chat of your rooms"),
    }
}

/// `q` words (and "from:name"), `has` (files,images,links,code), `since` (day, week), `conv`
/// (one chat; else all).
fn search(r: &Request) -> Reply {
    let (text, from) = crate::search_ui::parse(r.query.get("q").map(String::as_str).unwrap_or(""));
    let mut has = 0;
    for h in r.query.get("has").map(String::as_str).unwrap_or("").split(',').filter(|h| !h.is_empty()) {
        has |= match h {
            "files" => HAS_FILE,
            "images" => HAS_IMAGE,
            "links" => HAS_LINK,
            "code" => HAS_CODE,
            _ => return Reply::err(400, "\"has\" is a list of files, images, links, code"),
        };
    }
    let now = chat::now_ms();
    let after = match r.query.get("since").map(String::as_str) {
        None | Some("") => None,
        Some("day") => Some(now - DAY_MS),
        Some("week") => Some(now - 7 * DAY_MS),
        Some(_) => return Reply::err(400, "\"since\" is day or week"),
    };
    let from = from.or_else(|| r.query.get("from").cloned().filter(|f| !f.is_empty()));
    if text.is_empty() && from.is_none() && has == 0 && after.is_none() {
        return Reply::err(400, "give \"q\", \"from\", \"has\" or \"since\"");
    }
    let convs = r.query.get("conv").filter(|c| !c.is_empty()).map(|c| vec![c.clone()]).unwrap_or_default();
    let found = chats::chat_search(Search { text, convs, from, has, after, before: None }, 100);
    Reply::ok(json!({ "found": found.iter().map(|f| message(&f.conv, &f.msg)).collect::<Vec<_>>() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_did_not_go_says_why_in_words() {
        use chat::SendError::*;
        for e in [NobodyOnline, TooBig, NotAllowed] {
            // As `chats::chat_send` gives it.
            let name = format!("{e:?}");
            let said = not_sent(&name);
            assert!(said.contains(' ') && !said.contains(&name), "{name}: {said}");
        }
        assert_eq!(not_sent("no chat in this room"), "no chat in this room");
    }

    #[test]
    fn a_private_message_goes_by_the_phone_of_who_is_away() {
        let dm = |conv: &str, via: Option<&str>, phone: Option<&str>| chats::DmItem { conv: conv.into(), key: "k".into(), name: "n".into(), unread: 0, via: via.map(Into::into), phone: phone.map(Into::into), quietly: None, history: true };
        let dms = [dm("dm:a:b", None, Some("PHONE")), dm("dm:a:c", Some("HERE"), Some("PHONE")), dm("dm:a:d", None, None)];
        assert_eq!(carrier(&dms, "dm:a:b").as_deref(), Some("PHONE"), "away, their phone is told");
        assert_eq!(carrier(&dms, "dm:a:c").as_deref(), Some("HERE"), "online first");
        assert_eq!(carrier(&dms, "dm:a:d"), None, "away and no phone");
        assert_eq!(carrier(&dms, "dm:a:e"), None, "no such chat");
    }
}
