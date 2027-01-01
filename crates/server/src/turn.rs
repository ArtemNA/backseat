//! The relay (TURN) for pairs with no direct path: who may use it, what may go through it, the
//! logins, and the month's traffic. The server never carries that traffic: it hands out
//! short-lived logins to a TURN server elsewhere. Without STREAMER_TURN there is no relay and
//! nothing here runs.
//!
//! The TURN server's own keys stay here; an app gets only a login that ends by itself.

use protocol::relay::{Allow, Level, Login, Order, Rules};
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const GB: u64 = 1_000_000_000;
pub const MB: u64 = 1_000_000;

/// Where logins come from.
#[derive(Clone)]
pub enum Provider {
    /// Cloudflare Realtime TURN: a login made for each member, which can be taken back.
    Cloudflare { key_id: String, token: String, api: String },
    /// Any TURN server with one fixed login. It cannot be taken back: at the limit only new
    /// members get none.
    Fixed { urls: Vec<String>, username: String, credential: String },
}

/// Where the used traffic is read: Cloudflare's own count for the TURN key (what it bills).
#[derive(Clone)]
pub struct Meter {
    pub account: String,
    pub token: String,
    pub key_id: String,
    pub api: String,
    pub every: Duration,
}

/// Which rooms may use the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rooms {
    /// All but those anyone made; with `open` those too.
    All { open: bool },
    /// These codes, with `signed` the rooms made with the owner's secret, and with `open` those
    /// anyone made (`open`).
    Some { codes: HashSet<String>, signed: bool, open: bool },
}

/// Who made a room, as its code says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Owner,
    /// Made by whoever asked, on a server with `open` rooms.
    Anyone,
    /// The code has no signature of ours.
    Unknown,
}

impl Rooms {
    /// "all", or a list of room codes and the word "signed"; "open" beside either.
    fn parse(s: &str) -> Self {
        let (mut codes, mut all, mut signed, mut open) = (HashSet::new(), false, false, false);
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "all" => all = true,
                "signed" => signed = true,
                "open" => open = true,
                _ => {
                    codes.insert(part.replace('-', "").to_ascii_uppercase());
                }
            }
        }
        if all { Self::All { open } } else { Self::Some { codes, signed, open } }
    }

    fn has(&self, room: &str, by: By) -> bool {
        match self {
            Self::All { open } => *open || by != By::Anyone,
            Self::Some { codes, signed, open } => (*signed && by == By::Owner) || (*open && by == By::Anyone) || codes.contains(room),
        }
    }
}

/// The period's traffic and what happens as it runs out, in percent of `bytes`; None: that
/// step is off.
#[derive(Clone, Debug)]
pub struct Budget {
    pub bytes: u64,
    /// The day of the month (UTC) the count starts over, 1-28.
    pub reset_day: u32,
    pub warn: Option<u32>,
    pub limit: Option<u32>,
    pub off: Option<u32>,
    /// What may go through from `limit` on.
    pub limited: Allow,
}

impl Budget {
    fn past(&self, used: u64, pct: Option<u32>) -> bool {
        pct.is_some_and(|p| used as u128 * 100 >= self.bytes as u128 * p as u128)
    }

    fn level(&self, used: u64) -> Level {
        let past = |pct| self.past(used, pct);
        if past(self.off) {
            Level::Off
        } else if past(self.limit) {
            Level::Limited
        } else if past(self.warn) {
            Level::Warn
        } else {
            Level::Normal
        }
    }
}

/// Streams to phones over the relay (`Allow::phone_kbit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneStream {
    /// At most this; 0: none.
    pub kbit: u32,
    /// Only these of `Config::rooms`; None: all of them.
    pub rooms: Option<Rooms>,
    /// Percent of `Budget::bytes` from which there are none; None: until the limited rules.
    pub off: Option<u32>,
    /// `Rules::phone_idle_secs`, `Rules::phone_hidden_secs`.
    pub idle_secs: u32,
    pub hidden_secs: u32,
}

#[derive(Clone)]
pub struct Config {
    pub provider: Provider,
    pub rooms: Rooms,
    pub order: Order,
    /// `Rules::retry_secs`, `Rules::retry_max_secs`.
    pub retry: (u32, u32),
    pub allow: Allow,
    pub phone: PhoneStream,
    /// How long a login lasts.
    pub ttl: Duration,
    pub budget: Option<Budget>,
    pub meter: Option<Meter>,
}

/// A count this old no longer says how much is left: the relay goes to its limited rules (the
/// free traffic could run out unseen).
const STALE_AFTER: Duration = Duration::from_secs(24 * 3600);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// A login handed out again (a member asks after each break) has at least this part of its
/// time left.
const REUSE_LEFT: f64 = 0.5;

impl Config {
    /// From STREAMER_TURN_*; None when STREAMER_TURN is not set (no relay).
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_vars(&|k| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
    }

    pub fn from_vars(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let need = |k: &str| get(k).ok_or(format!("{k} is not set"));
        let num = |k: &str, default: u64| get(k).map_or(Ok(default), |v| v.parse::<u64>().map_err(|_| format!("{k}: {v} is not a whole number")));
        let Some(kind) = get("STREAMER_TURN") else { return Ok(None) };
        let provider = match kind.as_str() {
            "off" => return Ok(None),
            "cloudflare" => Provider::Cloudflare { key_id: need("STREAMER_TURN_KEY_ID")?, token: need("STREAMER_TURN_KEY_TOKEN")?, api: "https://rtc.live.cloudflare.com".into() },
            "fixed" => Provider::Fixed {
                urls: need("STREAMER_TURN_URLS")?.split(',').map(|u| u.trim().to_string()).filter(|u| !u.is_empty()).collect(),
                username: need("STREAMER_TURN_USERNAME")?,
                credential: need("STREAMER_TURN_CREDENTIAL")?,
            },
            _ => return Err(format!("STREAMER_TURN: {kind} is not one of cloudflare, fixed, off")),
        };
        let order = match get("STREAMER_TURN_ORDER").as_deref() {
            None | Some("direct-first") => Order::DirectFirst,
            Some("turn-first") => Order::TurnFirst,
            Some(v) => return Err(format!("STREAMER_TURN_ORDER: {v} is not one of direct-first, turn-first")),
        };
        // A day at most.
        let minutes = |k: &str, default: u64| num(k, default).map(|m| (m.clamp(1, 1440) * 60) as u32);
        let retry = minutes("STREAMER_TURN_DIRECT_RETRY_MINUTES", 10)?;
        let retry = (retry, minutes("STREAMER_TURN_DIRECT_RETRY_MAX_MINUTES", 60)?.max(retry));
        let allow = allow("STREAMER_TURN_ALLOW", get, "chat,voice", num("STREAMER_TURN_FILE_MB", 50)?)?;
        let phone = PhoneStream {
            kbit: match num("STREAMER_TURN_PHONE_STREAM_KBIT", 0)? {
                0 => 0,
                k @ 500..=50_000 => k as u32,
                _ => return Err("STREAMER_TURN_PHONE_STREAM_KBIT: 0, or from 500 to 50000".into()),
            },
            rooms: get("STREAMER_TURN_PHONE_STREAM_ROOMS").map(|r| Rooms::parse(&r)),
            off: Some(num("STREAMER_TURN_PHONE_STREAM_OFF_PCT", 70)?.min(1000) as u32).filter(|p| *p > 0),
            // A day at most.
            idle_secs: num("STREAMER_TURN_PHONE_STREAM_IDLE_MINUTES", 60)?.min(1440) as u32 * 60,
            hidden_secs: num("STREAMER_TURN_PHONE_STREAM_HIDDEN_MINUTES", 1)?.min(1440) as u32 * 60,
        };
        let hours = num("STREAMER_TURN_LOGIN_HOURS", 12)?;
        // Cloudflare's longest is 48 h.
        if !(1..=48).contains(&hours) {
            return Err("STREAMER_TURN_LOGIN_HOURS: from 1 to 48".into());
        }
        let budget = match num("STREAMER_TURN_BUDGET_GB", 0)? {
            0 => None,
            gb => {
                let step = |k: &str, default: u64| num(k, default).map(|p| (p > 0).then_some(p.min(1000) as u32));
                let day = num("STREAMER_TURN_RESET_DAY", 1)?;
                if !(1..=28).contains(&day) {
                    return Err("STREAMER_TURN_RESET_DAY: from 1 to 28".into());
                }
                Some(Budget {
                    bytes: gb.saturating_mul(GB),
                    reset_day: day as u32,
                    warn: step("STREAMER_TURN_WARN_PCT", 80)?,
                    limit: step("STREAMER_TURN_LIMIT_PCT", 90)?,
                    off: step("STREAMER_TURN_OFF_PCT", 95)?,
                    limited: self::allow("STREAMER_TURN_LIMITED_ALLOW", get, "chat,voice", num("STREAMER_TURN_LIMITED_FILE_MB", 0)?)?,
                })
            }
        };
        // Cloudflare counts the traffic; the server cannot (it never sees it). A limit nothing
        // measures would be a false promise: refused, not ignored.
        let meter = match (&provider, &budget) {
            (_, None) => None,
            (Provider::Cloudflare { key_id, .. }, Some(_)) => Some(Meter {
                account: need("STREAMER_TURN_ACCOUNT_ID")?,
                token: need("STREAMER_TURN_ANALYTICS_TOKEN")?,
                key_id: key_id.clone(),
                api: "https://api.cloudflare.com".into(),
                every: Duration::from_secs(60 * num("STREAMER_TURN_METER_MINUTES", 10)?.max(1)),
            }),
            (Provider::Fixed { .. }, Some(_)) => return Err("STREAMER_TURN_BUDGET_GB works with STREAMER_TURN=cloudflare only: nothing counts a fixed server's traffic".into()),
        };
        let rooms = Rooms::parse(&get("STREAMER_TURN_ROOMS").unwrap_or_default());
        Ok(Some(Self { provider, rooms, order, retry, allow, phone, ttl: Duration::from_secs(hours * 3600), budget, meter }))
    }
}

/// "chat,voice,stream" (or "none") with the largest file; files go with the chat.
fn allow(name: &str, get: &dyn Fn(&str) -> Option<String>, default: &str, file_mb: u64) -> Result<Allow, String> {
    let list = get(name).unwrap_or_else(|| default.into());
    let mut a = Allow::default();
    for part in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part {
            "none" => {}
            "chat" => a.chat = true,
            "voice" => a.voice = true,
            "stream" => a.stream = true,
            _ => return Err(format!("{name}: {part} is not one of chat, voice, stream, none")),
        }
    }
    if a.chat {
        a.max_file = file_mb.saturating_mul(MB);
    }
    Ok(a)
}

#[derive(Default)]
struct Used {
    /// Bytes in the current period, when they were read, and the period's start.
    read: Option<(u64, Instant, u64)>,
    /// When the first read was tried: a count that never came is stale too.
    since: Option<Instant>,
}

pub struct Relay {
    pub cfg: Config,
    used: Mutex<Used>,
    /// Logins handed out and not ended: taken back when the traffic is used up.
    given: Mutex<Vec<Login>>,
}

impl Relay {
    pub fn new(cfg: Config) -> Self {
        Self { cfg, used: Mutex::default(), given: Mutex::default() }
    }

    pub fn room_may(&self, room: &str, by: By) -> bool {
        self.cfg.rooms.has(room, by)
    }

    /// The rules now, for a room that has all of them.
    pub fn rules(&self) -> Rules {
        self.rules_at(protocol::temp::now(), Instant::now())
    }

    /// `rules` as they are in `room`, one of those that may use the relay.
    pub fn rules_in(&self, rules: &Rules, room: &str, by: By) -> Rules {
        let mut r = rules.clone();
        if self.cfg.phone.rooms.as_ref().is_some_and(|p| !p.has(room, by)) {
            r.allow.phone_kbit = 0;
        }
        r
    }

    /// `rules` in a handover's room: a profile's way to another device and nothing else.
    pub fn rules_for_handover(rules: &Rules) -> Rules {
        let mut r = rules.clone();
        r.allow = Allow { chat: r.allow.chat, max_file: r.allow.max_file, ..Allow::default() };
        r
    }

    fn rules_at(&self, unix: u64, now: Instant) -> Rules {
        let mut r = Rules { order: self.cfg.order, retry_secs: self.cfg.retry.0, retry_max_secs: self.cfg.retry.1, allow: Allow { phone_kbit: self.cfg.phone.kbit, ..self.cfg.allow }, phone_idle_secs: self.cfg.phone.idle_secs, phone_hidden_secs: self.cfg.phone.hidden_secs, ..Rules::default() };
        let Some(b) = &self.cfg.budget else { return r };
        let (start, next) = period(unix, b.reset_day);
        r.resets = Some(next);
        let u = self.used.lock().unwrap();
        // A count from before the reset says nothing about this period.
        if let Some((bytes, _, _)) = u.read.filter(|(_, _, s)| *s == start) {
            r.level = b.level(bytes);
            // Where everyone may have streams, `phone_kbit` only limits a phone's: without it they
            // would get more.
            if !r.allow.stream && b.past(bytes, self.cfg.phone.off) {
                r.allow.phone_kbit = 0;
            }
            r.used_pct = Some((bytes as u128 * 100 / b.bytes.max(1) as u128).min(u32::MAX as u128) as u32);
        }
        let stale = match (u.read, u.since) {
            (Some((_, at, _)), _) => now.saturating_duration_since(at) >= STALE_AFTER,
            (None, Some(at)) => now.saturating_duration_since(at) >= STALE_AFTER,
            (None, None) => false,
        };
        // A traffic that turns nothing off need not be known.
        if stale && (b.limit.is_some() || b.off.is_some()) {
            r.level = r.level.max(Level::Limited);
        }
        match r.level {
            Level::Normal | Level::Warn => {}
            Level::Limited => r.allow = narrower(r.allow, b.limited),
            Level::Off => r.allow = Allow::default(),
        }
        r
    }

    /// A login for one member that lasts `ttl`; blocking (an HTTP request to the provider).
    pub fn login(&self, ttl: Duration) -> Result<Login, String> {
        let ends = protocol::temp::now() + ttl.as_secs();
        match &self.cfg.provider {
            Provider::Fixed { urls, username, credential } => Ok(Login { urls: urls.clone(), username: username.clone(), credential: credential.clone(), ends: None }),
            Provider::Cloudflare { key_id, token, api } => {
                let l = new_login(api, key_id, token, ttl, ends)?;
                let mut given = self.given.lock().unwrap();
                let now = protocol::temp::now();
                given.retain(|g| g.ends.is_some_and(|e| e > now));
                given.push(l.clone());
                Ok(l)
            }
        }
    }

    /// Whether the provider takes the key: a login of a minute, for nobody; blocking. So that a wrong
    /// key is in the log at the start, not when someone first needs the relay.
    /// False: a fixed login, which only a connection could check.
    pub fn check_key(&self) -> Result<bool, String> {
        let Provider::Cloudflare { key_id, token, api } = &self.cfg.provider else { return Ok(false) };
        new_login(api, key_id, token, Duration::from_secs(60), 0)
            .map(|_| true)
            .map_err(|e| format!("the TURN key does not work: {}; check STREAMER_TURN_KEY_ID and STREAMER_TURN_KEY_TOKEN", self.hide(e)))
    }

    /// `text` from the provider without our keys and ids: it goes to the log.
    fn hide(&self, mut text: String) -> String {
        let mut own: Vec<&str> = vec![];
        if let Provider::Cloudflare { key_id, token, .. } = &self.cfg.provider {
            own.extend([key_id.as_str(), token]);
        }
        if let Some(m) = &self.cfg.meter {
            own.extend([m.account.as_str(), &m.token]);
        }
        for v in own.into_iter().filter(|v| !v.is_empty()) {
            text = text.replace(v, "...");
        }
        text
    }

    /// Whether `login`, given for `ttl`, has enough of its time left to be handed out again.
    pub fn fresh(&self, login: &Login, ttl: Duration) -> bool {
        login.ends.is_none_or(|e| e.saturating_sub(protocol::temp::now()) as f64 >= ttl.as_secs_f64() * REUSE_LEFT)
    }

    /// Takes back every login handed out; blocking. One that could not be taken back stays for
    /// the next time. Logins given before a restart are not known here: they end by themselves.
    pub fn take_back(&self) {
        let Provider::Cloudflare { key_id, token, api } = &self.cfg.provider else { return };
        let all = std::mem::take(&mut *self.given.lock().unwrap());
        let n = all.len();
        let now = protocol::temp::now();
        let left: Vec<Login> = all
            .into_iter()
            .filter(|l| l.ends.is_some_and(|e| e > now))
            .filter(|l| post(&format!("{api}/v1/turn/keys/{key_id}/credentials/{}/revoke", crate::percent_encode(&l.username)), token, "").inspect_err(|e| eprintln!("server: relay: a login was not taken back: {e}")).is_err())
            .collect();
        if n > 0 {
            println!("server: relay: {} of {n} logins taken back", n - left.len());
        }
        self.given.lock().unwrap().extend(left);
    }

    /// Reads the period's traffic; blocking.
    pub fn measure(&self) -> Result<(), String> {
        self.read_usage().map_err(|e| format!("the traffic is not known: {}; check STREAMER_TURN_ACCOUNT_ID and STREAMER_TURN_ANALYTICS_TOKEN if this goes on", self.hide(e)))
    }

    fn read_usage(&self) -> Result<(), String> {
        let (Some(m), Some(b)) = (&self.cfg.meter, &self.cfg.budget) else { return Ok(()) };
        let unix = protocol::temp::now();
        let (start, _) = period(unix, b.reset_day);
        self.used.lock().unwrap().since.get_or_insert_with(Instant::now);
        let body = serde_json::json!({
            "query": "query($account: string!, $key: string!, $from: Date!, $to: Date!) { viewer { accounts(filter: {accountTag: $account}) { callsTurnUsageAdaptiveGroups(limit: 1, filter: {keyId: $key, date_geq: $from, date_leq: $to}) { sum { egressBytes } } } } }",
            "variables": { "account": m.account, "key": m.key_id, "from": date(start), "to": date(unix) },
        });
        let bytes = parse_usage(&post(&format!("{}/client/v4/graphql", m.api), &m.token, &body.to_string())?)?;
        self.used.lock().unwrap().read = Some((bytes, Instant::now(), start));
        Ok(())
    }
}

/// Only what both allow.
fn narrower(a: Allow, b: Allow) -> Allow {
    Allow { chat: a.chat && b.chat, voice: a.voice && b.voice, stream: a.stream && b.stream, max_file: a.max_file.min(b.max_file), phone_kbit: if b.stream { a.phone_kbit } else { 0 } }
}

/// A login from Cloudflare that lasts `ttl`.
fn new_login(api: &str, key_id: &str, token: &str, ttl: Duration, ends: u64) -> Result<Login, String> {
    let body = serde_json::json!({ "ttl": ttl.as_secs() }).to_string();
    parse_login(&post(&format!("{api}/v1/turn/keys/{key_id}/credentials/generate-ice-servers"), token, &body)?, ends)
}

/// The TURN part of the answer ("iceServers" also holds STUN).
fn parse_login(answer: &str, ends: u64) -> Result<Login, String> {
    let v: serde_json::Value = serde_json::from_str(answer).map_err(|_| "the relay's answer is not JSON")?;
    let list = v["iceServers"].as_array().ok_or("the relay's answer has no iceServers")?;
    for s in list {
        if let (Some(u), Some(c)) = (s["username"].as_str(), s["credential"].as_str()) {
            let urls: Vec<String> = s["urls"].as_array().into_iter().flatten().filter_map(|u| u.as_str()).filter(|u| u.starts_with("turn:") || u.starts_with("turns:")).map(String::from).collect();
            if !urls.is_empty() {
                return Ok(Login { urls, username: u.into(), credential: c.into(), ends: Some(ends) });
            }
        }
    }
    Err("the relay's answer has no TURN login".into())
}

/// The bytes sent to clients. No groups: nothing used yet.
fn parse_usage(answer: &str) -> Result<u64, String> {
    let v: serde_json::Value = serde_json::from_str(answer).map_err(|_| "the usage answer is not JSON")?;
    // GraphQL says its errors in a 200 answer: taken for "nothing used", the limit never came.
    if let Some(e) = v["errors"].as_array().and_then(|e| e.first()) {
        return Err(format!("the usage query was refused: {}", e["message"].as_str().unwrap_or("no reason given")));
    }
    let groups = v["data"]["viewer"]["accounts"][0]["callsTurnUsageAdaptiveGroups"].as_array().ok_or("the usage answer has no such account")?;
    groups.iter().map(|g| g["sum"]["egressBytes"].as_u64().ok_or("the usage answer has no egressBytes".to_string())).sum()
}

/// Errors name no address: it holds the key's id or a login.
fn post(url: &str, token: &str, body: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(HTTP_TIMEOUT)).build().into();
    let mut r = agent.post(url).header("Authorization", &format!("Bearer {token}")).header("Content-Type", "application/json").send(body).map_err(|e| match e {
        ureq::Error::StatusCode(c) => format!("the provider answered {c}"),
        _ => "the provider cannot be reached".to_string(),
    })?;
    r.body_mut().read_to_string().map_err(|_| "the provider's answer broke off".into())
}

/// The period around `unix`: its start and the next one's, both at 00:00 UTC on `day`.
fn period(unix: u64, day: u32) -> (u64, u64) {
    let (y, m, d) = civil(unix);
    let next = |y: i64, m: u32| if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let before = |y: i64, m: u32| if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let (sy, sm) = if d >= day { (y, m) } else { before(y, m) };
    let (ny, nm) = next(sy, sm);
    (unix_of(sy, sm, day), unix_of(ny, nm, day))
}

/// "2026-12-24", UTC.
fn date(unix: u64) -> String {
    let (y, m, d) = civil(unix);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970 to a date and back (Howard Hinnant's algorithms, for dates after 1970).
fn civil(unix: u64) -> (i64, u32, u32) {
    let z = (unix / 86_400) as i64 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

fn unix_of(y: i64, m: u32, d: u32) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y / 400, y % 400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    ((era * 146_097 + doe - 719_468) * 86_400) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &[(&str, &str)]) -> Result<Option<Config>, String> {
        let m: std::collections::HashMap<String, String> = list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_vars(&|k| m.get(k).cloned())
    }

    const CF: [(&str, &str); 3] = [("STREAMER_TURN", "cloudflare"), ("STREAMER_TURN_KEY_ID", "k"), ("STREAMER_TURN_KEY_TOKEN", "t")];
    const METER: [(&str, &str); 3] = [("STREAMER_TURN_BUDGET_GB", "1000"), ("STREAMER_TURN_ACCOUNT_ID", "a"), ("STREAMER_TURN_ANALYTICS_TOKEN", "t2")];

    #[test]
    fn settings() {
        assert!(vars(&[]).unwrap().is_none());
        assert!(vars(&[("STREAMER_TURN", "off")]).unwrap().is_none());
        let c = vars(&CF).unwrap().unwrap();
        assert_eq!(c.allow, Allow { chat: true, voice: true, stream: false, max_file: 50 * MB, phone_kbit: 0 });
        assert_eq!((c.order, c.retry), (Order::DirectFirst, (600, 3600)));
        // No room listed: none may use it.
        assert!(!c.rooms.has("8TJB5QCWEATF", By::Owner));
        assert!(c.budget.is_none() && c.meter.is_none());
        let with = |more: &[(&str, &str)]| vars(&[&CF[..], more].concat());
        assert_eq!(with(&[("STREAMER_TURN_ALLOW", "voice")]).unwrap().unwrap().allow, Allow { voice: true, ..Allow::default() });
        let c = with(&[("STREAMER_TURN_ORDER", "turn-first"), ("STREAMER_TURN_DIRECT_RETRY_MINUTES", "90")]).unwrap().unwrap();
        assert_eq!((c.order, c.retry), (Order::TurnFirst, (5400, 5400)));
        assert!(with(&[("STREAMER_TURN_ALLOW", "none")]).unwrap().unwrap().allow.nothing());
        // Mistakes are said, not guessed around.
        for bad in [("STREAMER_TURN_ALLOW", "video"), ("STREAMER_TURN_FILE_MB", "50MB"), ("STREAMER_TURN_ORDER", "later"), ("STREAMER_TURN_LOGIN_HOURS", "72"), ("STREAMER_TURN_BUDGET_GB", "1000")] {
            assert!(with(&[bad]).is_err(), "{bad:?}");
        }
        assert!(vars(&[("STREAMER_TURN", "cloudflare")]).is_err());
        assert!(vars(&[("STREAMER_TURN", "fixed"), ("STREAMER_TURN_URLS", "turn:h:3478"), ("STREAMER_TURN_USERNAME", "u"), ("STREAMER_TURN_CREDENTIAL", "c"), ("STREAMER_TURN_BUDGET_GB", "5")]).is_err());
    }

    #[test]
    fn rooms() {
        let r = Rooms::parse("8tjb-5qcw-eatf, signed");
        assert!(r.has("8TJB5QCWEATF", By::Unknown) && r.has("ANYTHING", By::Owner) && !r.has("ANYTHING", By::Unknown));
        assert!(!Rooms::parse("8TJB5QCWEATF").has("ANYTHING", By::Owner));
        assert!(Rooms::parse("all").has("ANYTHING", By::Unknown));
        // What strangers make costs the owner nothing unless they say so.
        assert!(!Rooms::parse("all").has("ANYTHING", By::Anyone) && !Rooms::parse("signed").has("ANYTHING", By::Anyone));
        assert!(Rooms::parse("open, all").has("ANYTHING", By::Anyone) && Rooms::parse("open").has("ANYTHING", By::Anyone));
        assert!(!Rooms::parse("open").has("ANYTHING", By::Owner));
        assert!(!Rooms::parse("").has("", By::Unknown));
    }

    #[test]
    fn periods() {
        let at = |y, m, d| unix_of(y, m, d);
        assert_eq!(at(2026, 12, 24), 1_798_070_400);
        assert_eq!(date(1_798_070_400 + 86_399), "2026-12-24");
        assert_eq!(date(at(2028, 2, 29)), "2028-02-29");
        assert_eq!(period(at(2026, 12, 24) + 5, 1), (at(2026, 12, 1), at(2027, 1, 1)));
        assert_eq!(period(at(2027, 1, 14), 15), (at(2026, 12, 15), at(2027, 1, 15)));
        assert_eq!(period(at(2027, 1, 15), 15), (at(2027, 1, 15), at(2027, 2, 15)));
    }

    #[test]
    fn levels_and_rules() {
        let r = Relay::new(vars(&[&CF[..], &METER[..]].concat()).unwrap().unwrap());
        let (unix, now) = (unix_of(2026, 12, 24), Instant::now());
        let start = unix_of(2026, 12, 1);
        let at = |used: u64| {
            r.used.lock().unwrap().read = Some((used, now, start));
            r.rules_at(unix, now)
        };
        let full = Allow { chat: true, voice: true, max_file: 50 * MB, ..Allow::default() };
        let first = r.rules_at(unix, now);
        assert_eq!((first.level, first.used_pct, first.resets), (Level::Normal, None, Some(unix_of(2027, 1, 1))));
        assert_eq!((at(800 * GB - 1).level, at(800 * GB - 1).allow), (Level::Normal, full));
        assert_eq!((at(800 * GB).level, at(800 * GB).allow, at(800 * GB).used_pct), (Level::Warn, full, Some(80)));
        assert_eq!((at(900 * GB).level, at(900 * GB).allow), (Level::Limited, Allow { max_file: 0, ..full }));
        // Off a little early: the count comes late.
        assert_eq!(at(950 * GB - 1).level, Level::Limited);
        assert_eq!(at(950 * GB).level, Level::Off);
        assert!(at(950 * GB).allow.nothing());
        // The next period starts from nothing.
        assert_eq!(r.rules_at(unix_of(2027, 1, 1), now).level, Level::Normal);
        // A count a day old: limited, not trusted.
        at(0);
        assert_eq!(r.rules_at(unix, now + STALE_AFTER).level, Level::Limited);
        // One that never came, too.
        *r.used.lock().unwrap() = Used { read: None, since: Some(now) };
        assert_eq!(r.rules_at(unix, now + STALE_AFTER).level, Level::Limited);
    }

    /// No limit, or a server whose traffic nothing counts: the relay is never turned off. The same
    /// with a limit that only warns.
    #[test]
    fn no_limit_never_turns_it_off() {
        let fixed = [("STREAMER_TURN", "fixed"), ("STREAMER_TURN_URLS", "turn:h:3478"), ("STREAMER_TURN_USERNAME", "u"), ("STREAMER_TURN_CREDENTIAL", "c")];
        let (unix, now) = (unix_of(2026, 12, 24), Instant::now());
        for v in [&CF[..], &fixed[..]] {
            let r = Relay::new(vars(v).unwrap().unwrap());
            r.measure().unwrap();
            let rules = r.rules_at(unix, now + STALE_AFTER * 40);
            assert_eq!((rules.level, rules.allow, rules.resets), (Level::Normal, r.cfg.allow, None));
        }
        let only_warns = [("STREAMER_TURN_LIMIT_PCT", "0"), ("STREAMER_TURN_OFF_PCT", "0")];
        let r = Relay::new(vars(&[&CF[..], &METER[..], &only_warns[..]].concat()).unwrap().unwrap());
        r.used.lock().unwrap().read = Some((5000 * GB, now, unix_of(2026, 12, 1)));
        assert_eq!((r.rules_at(unix, now).level, r.rules_at(unix, now).allow), (Level::Warn, r.cfg.allow));
        assert_eq!(r.rules_at(unix, now + STALE_AFTER).allow, r.cfg.allow, "nor when its count stops coming");
    }

    /// Streams to phones: off unless asked for, in the rooms named only, and over from the percent
    /// set; the rest goes on. An app that does not know them reads `stream`, which stays off.
    #[test]
    fn streams_to_phones() {
        let with = |more: &[(&str, &str)]| vars(&[&CF[..], &METER[..], more].concat());
        assert_eq!(with(&[]).unwrap().unwrap().phone, PhoneStream { kbit: 0, rooms: None, off: Some(70), idle_secs: 3600, hidden_secs: 60 });
        for bad in [("STREAMER_TURN_PHONE_STREAM_KBIT", "4"), ("STREAMER_TURN_PHONE_STREAM_KBIT", "4 Mbit"), ("STREAMER_TURN_PHONE_STREAM_IDLE_MINUTES", "hour")] {
            assert!(with(&[bad]).is_err(), "{bad:?}");
        }
        let on = ("STREAMER_TURN_PHONE_STREAM_KBIT", "4000");
        let r = Relay::new(with(&[on, ("STREAMER_TURN_PHONE_STREAM_ROOMS", "AAAA")]).unwrap().unwrap());
        let (unix, now) = (unix_of(2026, 12, 24), Instant::now());
        let at = |used: u64| {
            r.used.lock().unwrap().read = Some((used, now, unix_of(2026, 12, 1)));
            r.rules_at(unix, now)
        };
        let a = at(700 * GB - 1);
        assert_eq!((a.level, a.allow.phone_kbit, a.allow.stream, a.phone_idle_secs), (Level::Normal, 4000, false, 3600));
        assert_eq!((r.rules_in(&a, "AAAA", By::Unknown), r.rules_in(&a, "BBBB", By::Unknown).allow), (a.clone(), r.cfg.allow));
        assert_eq!((at(700 * GB).level, at(700 * GB).allow), (Level::Normal, r.cfg.allow));
        // Never turned off by itself: until the limited rules.
        let r = Relay::new(with(&[on, ("STREAMER_TURN_PHONE_STREAM_OFF_PCT", "0")]).unwrap().unwrap());
        for (gb, kbit) in [(899, 4000), (900, 0)] {
            r.used.lock().unwrap().read = Some((gb * GB, now, unix_of(2026, 12, 1)));
            assert_eq!(r.rules_in(&r.rules_at(unix, now), "BBBB", By::Unknown).allow.phone_kbit, kbit);
        }
        // Every limit taken off: for phones alone, and for everyone (a phone's bitrate stays, if set).
        let off = [("STREAMER_TURN_PHONE_STREAM_KBIT", "50000"), ("STREAMER_TURN_PHONE_STREAM_OFF_PCT", "0"), ("STREAMER_TURN_PHONE_STREAM_IDLE_MINUTES", "0"), ("STREAMER_TURN_PHONE_STREAM_HIDDEN_MINUTES", "0"), ("STREAMER_TURN_LIMIT_PCT", "0"), ("STREAMER_TURN_OFF_PCT", "0")];
        let all = [on, ("STREAMER_TURN_ALLOW", "chat,voice,stream"), ("STREAMER_TURN_LIMITED_ALLOW", "chat,voice,stream")];
        for (more, gb, want) in [(&off[..], 5000, (50_000, false, 0, 0)), (&all[..], 940, (4000, true, 3600, 60))] {
            let r = Relay::new(with(more).unwrap().unwrap());
            r.used.lock().unwrap().read = Some((gb * GB, now, unix_of(2026, 12, 1)));
            let a = r.rules_at(unix, now);
            assert_eq!((a.allow.phone_kbit, a.allow.stream, a.phone_idle_secs, a.phone_hidden_secs), want);
        }
    }

    /// The limited rules never give back what the ordinary ones refuse.
    #[test]
    fn limited_only_narrows() {
        let more = [("STREAMER_TURN_ALLOW", "voice"), ("STREAMER_TURN_LIMITED_ALLOW", "chat,voice,stream"), ("STREAMER_TURN_LIMITED_FILE_MB", "500")];
        let r = Relay::new(vars(&[&CF[..], &METER[..], &more[..]].concat()).unwrap().unwrap());
        let (unix, now) = (unix_of(2026, 12, 24), Instant::now());
        r.used.lock().unwrap().read = Some((940 * GB, now, unix_of(2026, 12, 1)));
        assert_eq!(r.rules_at(unix, now).allow, Allow { voice: true, ..Allow::default() });
    }

    #[test]
    fn answers() {
        let l = parse_login(r#"{"iceServers":[{"urls":["stun:s:3478"]},{"urls":["turn:t:3478?transport=udp","turns:t:443?transport=tcp"],"username":"u","credential":"c"}]}"#, 9).unwrap();
        assert_eq!((l.urls.len(), l.username.as_str(), l.ends), (2, "u", Some(9)));
        assert!(parse_login(r#"{"iceServers":[{"urls":["stun:s:3478"]}]}"#, 9).is_err());
        let usage = |groups: &str| parse_usage(&format!(r#"{{"data":{{"viewer":{{"accounts":[{{"callsTurnUsageAdaptiveGroups":{groups}}}]}}}},"errors":null}}"#));
        assert_eq!(usage(r#"[{"sum":{"egressBytes":12}}]"#), Ok(12));
        assert_eq!(usage("[]"), Ok(0));
        // Refused, a wrong account, a changed answer: never "nothing used".
        assert!(parse_usage(r#"{"data":null,"errors":[{"message":"no access"}]}"#).unwrap_err().contains("no access"));
        assert!(parse_usage(r#"{"data":{"viewer":{"accounts":[]}},"errors":null}"#).is_err());
        assert!(usage(r#"[{"sum":{}}]"#).is_err());
    }
}
