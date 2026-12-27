// SPDX-License-Identifier: GPL-3.0-or-later
//! News from Audiophile Heaven and the one-time announcement card: the feed,
//! its rules, its cache and its one background thread (format v1). The start
//! screen, the card and the settings rows that show it live in
//! `news_view.rs` and `settings_ui.rs`.
//!
//! - One static JSON (v1) from one address, [`FEED_URL`]. While it is `None`
//!   the spot and the card stay hidden and nothing is fetched.
//! - Validated strictly. Anything else is ignored silently and the last good
//!   copy stays: offline, a timeout, an HTTP error, a redirect, a web
//!   page sent in place of the file, wrong JSON.
//! - One host: the feed, every photo and every review link share the feed's
//!   origin (scheme, host and port), so the settings hint can name it
//!   truthfully. Only the announcement's own links (a store page lives
//!   elsewhere) may point to another host, and they must be https.
//! - Every request runs on one background thread, never on the UI, playback
//!   or seek path: a plain GET with no cookies, no IDs, no conditional
//!   headers (an ETag can carry an ID), no redirects, and the app's name as
//!   the user agent.
//! - Photos are kept on disk, 20 MB at most, the oldest first to go.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::trace::trace;

/// The feed's address: one constant (a stable address on the website's
/// domain, served from a cache, never from the web server itself). `None`
/// while there is no feed: no spot, no card, no request.
pub const FEED_URL: Option<&str> = None;

/// At most this many reviews in a feed; a longer list is not v1.
pub const MAX_ITEMS: usize = 10;
/// The news cache (the feed and its photos) on disk, at most.
pub const CACHE_CAP: u64 = 20 * 1024 * 1024;
/// One check a day at most.
pub const CHECK_EVERY: u64 = 24 * 60 * 60;
/// On the first start, reviews from the last 14 days count as new.
pub const FIRST_NEW_DAYS: i64 = 14;
/// The feed is a few kilobytes; anything far larger is not ours.
const FEED_MAX_BYTES: u64 = 256 * 1024;
/// A 768 px photo is well under this.
const PHOTO_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Waiting longer than this for the site is pointless; the thread is free
/// again after it (the UI never waits at all).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
/// Waiting for the reply's headers.
const RECV_TIMEOUT: Duration = Duration::from_secs(8);

// ------------------------------------------------------------ addresses

/// Scheme, host and port: what "the same host" means here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub scheme: &'static str,
    pub host: String,
    pub port: Option<u16>,
}

impl Origin {
    /// The host as people read it: "audiophile-heaven.com".
    pub fn label(&self) -> String {
        self.host.strip_prefix("www.").unwrap_or(&self.host).to_string()
    }
}

/// "https://host[:port]/path" -> its origin and path. Only http and https,
/// a plain host name or IPv4 address, no user name, no spaces or control
/// characters; anything else is not an address we use.
pub fn parse_url(s: &str) -> Option<(Origin, String)> {
    if s.len() > 2048 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = if let Some(r) = s.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = s.strip_prefix("http://") {
        ("http", r)
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, path) = rest.split_at(end);
    if auth.is_empty() || auth.contains('@') {
        return None;
    }
    let (host, port) = match auth.split_once(':') {
        Some((h, p)) => (h, Some(p.parse::<u16>().ok().filter(|p| *p > 0)?)),
        None => (auth, None),
    };
    let host = host.to_ascii_lowercase();
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if !host_ok {
        return None;
    }
    let path = if path.is_empty() { "/".to_string() } else { path.to_string() };
    Some((Origin { scheme, host, port }, path))
}

/// An address on exactly this origin (the one-host rule).
pub fn same_origin(url: &str, origin: &Origin) -> bool {
    parse_url(url).is_some_and(|(o, _)| &o == origin)
}

/// An address the browser may open from the announcement: https, any host.
pub fn https_url(url: &str) -> bool {
    parse_url(url).is_some_and(|(o, _)| o.scheme == "https")
}

/// Where the feed comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Fetch {
    /// A GET to this address.
    Http(String),
    /// Tests only: a local file; its photos are the files of the same name
    /// next to it (never a request).
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub fetch: Fetch,
    /// The origin every photo and review link must share.
    pub origin: Origin,
}

/// The feed in use: `AH_NEWS_FEED` for tests (a local file path, or an
/// `http://127.0.0.1:PORT/…` / `http://localhost:PORT/…` address; anything
/// else is refused), else [`FEED_URL`] (https only). None: no news at all.
pub fn source() -> Option<Source> {
    static SRC: OnceLock<Option<Source>> = OnceLock::new();
    SRC.get_or_init(|| {
        let over = std::env::var("AH_NEWS_FEED").ok().filter(|v| !v.trim().is_empty());
        let s = match over {
            Some(v) => source_from_override(v.trim()),
            None => FEED_URL.and_then(source_from_url),
        };
        match &s {
            Some(s) => trace(&format!("news: feed {:?}, origin {}://{}", s.fetch, s.origin.scheme, s.origin.host)),
            None => trace("news: no feed address (the spot and the card stay hidden)"),
        }
        s
    })
    .clone()
}

/// The production address: https only.
fn source_from_url(url: &str) -> Option<Source> {
    let (origin, _) = parse_url(url).filter(|(o, _)| o.scheme == "https")?;
    Some(Source { fetch: Fetch::Http(url.to_string()), origin })
}

/// The test override: a local file or a local http server, nothing else.
pub fn source_from_override(v: &str) -> Option<Source> {
    if v.starts_with('/') {
        // a local file stands in for the site: its links and photos must be
        // on the site's own origin, like the real feed's
        let (origin, _) = parse_url(crate::brand::WEBSITE)?;
        return Some(Source { fetch: Fetch::File(PathBuf::from(v)), origin });
    }
    match parse_url(v) {
        Some((o, _)) if o.scheme == "http" && o.port.is_some() && (o.host == "127.0.0.1" || o.host == "localhost") => {
            Some(Source { fetch: Fetch::Http(v.to_string()), origin: o })
        }
        _ => {
            eprintln!("ah-player: AH_NEWS_FEED refused: a local file or http://127.0.0.1:PORT/… only");
            None
        }
    }
}

// ------------------------------------------------------------ dates

/// A civil date as days since 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(pub i64);

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl Date {
    pub fn from_ymd(y: i64, m: u32, d: u32) -> Option<Date> {
        if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
            return None;
        }
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let dim = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize - 1];
        if d > dim {
            return None;
        }
        // days from civil (H. Hinnant)
        let y2 = if m <= 2 { y - 1 } else { y };
        let era = y2.div_euclid(400);
        let yoe = y2 - era * 400;
        let mp = (m as i64 + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(Date(era * 146097 + doe - 719468))
    }

    /// "2026-11-24", or the date part of an ISO time ("2026-11-24T…").
    pub fn parse(s: &str) -> Option<Date> {
        let s = s.trim();
        let d = s.get(..10)?;
        if s.len() > 10 && !s[10..].starts_with('T') {
            return None;
        }
        let b = d.as_bytes();
        if b[4] != b'-' || b[7] != b'-' || !d.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
            return None;
        }
        Date::from_ymd(d[..4].parse().ok()?, d[5..7].parse().ok()?, d[8..10].parse().ok()?)
    }

    pub fn ymd(self) -> (i64, u32, u32) {
        let z = self.0 + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
    }

    /// "24 Nov 2026".
    pub fn label(self) -> String {
        let (y, m, d) = self.ymd();
        format!("{d} {} {y}", MONTHS[m as usize - 1])
    }

    /// "24 Nov" (this year).
    pub fn short_label(self) -> String {
        let (_, m, d) = self.ymd();
        format!("{d} {}", MONTHS[m as usize - 1])
    }

    pub fn from_secs(secs: i64) -> Date {
        Date(secs.div_euclid(86400))
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Seconds east of UTC at this moment (the user's own clock for "today").
pub fn local_offset(at: u64) -> i64 {
    ah_platform::clock::local(at as i64).map_or(0, |l| l.ahead as i64)
}

/// Today on the user's clock.
fn clock_today() -> Date {
    let now = now_secs();
    Date::from_secs(now as i64 + local_offset(now))
}

/// Today for the news rules (new, the announcement's window);
/// `AH_NEWS_NOW=YYYY-MM-DD` makes tests deterministic.
pub fn today() -> Date {
    std::env::var("AH_NEWS_NOW").ok().and_then(|v| Date::parse(&v)).unwrap_or_else(clock_today)
}

/// "Today at 20:41", "Yesterday at 09:12", "3 Dec at 20:41", "3 Dec 2025"
/// (on the user's own clock).
pub fn when_label(secs: u64) -> String {
    let local = secs as i64 + local_offset(secs);
    let day = Date::from_secs(local);
    let hm = local.rem_euclid(86400);
    let clock = format!("{:02}:{:02}", hm / 3600, (hm % 3600) / 60);
    let today = clock_today();
    if day == today {
        format!("Today at {clock}")
    } else if day.0 == today.0 - 1 {
        format!("Yesterday at {clock}")
    } else if day.ymd().0 == today.ymd().0 {
        format!("{} at {clock}", day.short_label())
    } else {
        day.label()
    }
}

// ------------------------------------------------------------ the feed

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// The site's own category name ("IEMs", "Headphones").
    pub subtitle: String,
    pub image: Option<String>,
    pub url: String,
    pub date: Date,
}

impl Item {
    /// "IEMs · 24 Nov 2026".
    pub fn meta(&self) -> String {
        if self.subtitle.is_empty() { self.date.label() } else { format!("{} · {}", self.subtitle, self.date.label()) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Announcement {
    pub id: String,
    pub title: String,
    pub text: String,
    pub image: Option<String>,
    pub links: Vec<Link>,
    pub from: Date,
    pub until: Date,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Feed {
    /// Newest first, at most [`MAX_ITEMS`].
    pub items: Vec<Item>,
    pub announcement: Option<Announcement>,
}

/// Text from the file as it may be shown: no control or direction-override
/// characters, white space folded to single spaces, at most `max` characters
/// (then "…"). Nothing from the file is ever shown raw.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in s.chars() {
        if matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}') {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    if out.chars().count() > max {
        out = out.chars().take(max.saturating_sub(1)).collect::<String>().trim_end().to_string() + "…";
    }
    out
}

fn text(v: &Value, key: &str, max: usize) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(|s| clean(s, max)).filter(|s| !s.is_empty())
}

/// One review, or None when it misses something or breaks the one-host rule.
fn item(v: &Value, origin: &Origin) -> Option<Item> {
    if !v.is_object() {
        return None;
    }
    // v1 knows reviews; other kinds are for later apps
    if v.get("kind").is_some_and(|k| k.as_str() != Some("review")) {
        return None;
    }
    let id = text(v, "id", 128)?;
    let title = text(v, "title", 200)?;
    let url = v.get("url").and_then(Value::as_str)?.to_string();
    if !same_origin(&url, origin) {
        return None;
    }
    let date = Date::parse(v.get("date").and_then(Value::as_str)?)?;
    // a photo on another host is never fetched: the row keeps its quiet surface
    let image = v.get("image").and_then(Value::as_str).filter(|u| same_origin(u, origin)).map(str::to_string);
    // the kind is a short label ("IEMs", "Headphones"): longer would run
    // under "Read review" on hover
    Some(Item { id, title, subtitle: text(v, "subtitle", 20).unwrap_or_default(), image, url, date })
}

fn announcement(v: &Value, origin: &Origin) -> Option<Announcement> {
    if !v.is_object() {
        return None;
    }
    let id = text(v, "id", 128)?;
    let title = text(v, "title", 80)?;
    let from = Date::parse(v.get("show_from").and_then(Value::as_str)?)?;
    let until = Date::parse(v.get("show_until").and_then(Value::as_str)?)?;
    if until < from {
        return None;
    }
    let image = v.get("image").and_then(Value::as_str).filter(|u| same_origin(u, origin)).map(str::to_string);
    let links: Vec<Link> = v
        .get("links")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| {
                    let label = text(l, "label", 24)?;
                    let url = l.get("url").and_then(Value::as_str).filter(|u| https_url(u))?.to_string();
                    Some(Link { label, url })
                })
                .take(2)
                .collect()
        })
        .unwrap_or_default();
    // an announcement with no usable link would only offer "Not now"
    if links.is_empty() {
        return None;
    }
    Some(Announcement { id, title, text: text(v, "text", 300).unwrap_or_default(), image, links, from, until })
}

/// A v1 feed, strictly: `"v": 1`, a `news` list of at most ten reviews, each
/// with an id, a title, a link on the feed's own origin and a date; an item
/// missing one is skipped. Anything else (another version, HTML, a cut-off
/// file, eleven items, a list where no item is usable) is not a feed.
pub fn validate(bytes: &[u8], origin: &Origin) -> Option<Feed> {
    if bytes.len() as u64 > FEED_MAX_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let o = v.as_object()?;
    if o.get("v")?.as_u64()? != 1 {
        return None;
    }
    let news = o.get("news")?.as_array()?;
    if news.len() > MAX_ITEMS {
        return None;
    }
    let mut ids = HashSet::new();
    let items: Vec<Item> = news.iter().filter_map(|n| item(n, origin)).filter(|i| ids.insert(i.id.clone())).collect();
    // a host change that broke every link must not empty a spot that showed
    if !news.is_empty() && items.is_empty() {
        return None;
    }
    let announcement = o.get("announcement").and_then(|a| announcement(a, origin));
    Some(Feed { items, announcement })
}

// ------------------------------------------------------------ the rules

/// At most one check a day: due when none was made yet, a day has passed,
/// or the clock went back by more than a day.
pub fn fetch_due(last: Option<u64>, now: u64) -> bool {
    match last {
        None => true,
        Some(t) => now >= t.saturating_add(CHECK_EVERY) || t > now.saturating_add(CHECK_EVERY),
    }
}

/// The reviews that count as new: on the first start (`seen` is None) those
/// from the last 14 days; later, those not in the list last seen.
pub fn new_ids(items: &[Item], seen: Option<&[String]>, today: Date) -> HashSet<String> {
    items
        .iter()
        .filter(|i| match seen {
            None => i.date.0 >= today.0 - FIRST_NEW_DAYS,
            Some(s) => !s.iter().any(|x| *x == i.id),
        })
        .map(|i| i.id.clone())
        .collect()
}

/// The announcement may show: today within its window, its id not dismissed.
pub fn announcement_due(a: &Announcement, today: Date, dismissed: &[String]) -> bool {
    a.from <= today && today <= a.until && !dismissed.iter().any(|d| *d == a.id)
}

/// Which cache files go so that the rest fits in `cap` (`reserved` bytes
/// are kept for the feed itself): the oldest first.
pub fn evict_plan(files: &[(PathBuf, u64, SystemTime)], reserved: u64, cap: u64) -> Vec<PathBuf> {
    let mut v: Vec<&(PathBuf, u64, SystemTime)> = files.iter().collect();
    v.sort_by_key(|f| f.2);
    let mut total: u64 = reserved + files.iter().map(|f| f.1).sum::<u64>();
    let mut out = Vec::new();
    for f in v {
        if total <= cap {
            break;
        }
        total -= f.1;
        out.push(f.0.clone());
    }
    out
}

// ------------------------------------------------------------ what is kept

/// The news cache: the last good feed and the photos.
pub fn cache_dir() -> PathBuf {
    crate::settings::cache_dir().join("news")
}

fn feed_path() -> PathBuf {
    cache_dir().join("feed.json")
}

fn photo_path(url: &str) -> PathBuf {
    // FNV-1a: a stable file name per address
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    cache_dir().join("photos").join(format!("{h:016x}"))
}

/// The last good copy, checked again against the origin in use (a copy
/// from another address never shows).
pub fn load_cached(src: &Source) -> Option<Feed> {
    let bytes = std::fs::read(feed_path()).ok()?;
    validate(&bytes, &src.origin)
}

/// What the news remembers between starts (in the state folder, so clearing
/// the cache never brings a dismissed card back).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// When the last check was sent (seconds since 1970).
    pub last_check: Option<u64>,
    /// When the last good copy arrived.
    pub last_good: Option<u64>,
    /// The ids in the list last seen; None before the first list was seen.
    pub seen: Option<Vec<String>>,
    /// Announcements answered (any button, or Esc).
    pub dismissed: Vec<String>,
}

impl State {
    pub fn path() -> PathBuf {
        crate::settings::state_dir().join("news.json")
    }
    pub fn load() -> Self {
        crate::settings::read_json(&Self::path())
    }
    pub fn save(&mut self) {
        if let Some(s) = self.seen.as_mut() {
            let n = s.len();
            if n > 64 {
                s.drain(..n - 64);
            }
        }
        let n = self.dismissed.len();
        if n > 64 {
            self.dismissed.drain(..n - 64);
        }
        crate::settings::write_json(&Self::path(), self);
    }
}

/// Keep the cache under its cap: the oldest photos go first (the feed stays).
fn enforce_cap() {
    let reserved = std::fs::metadata(feed_path()).map(|m| m.len()).unwrap_or(0);
    let Ok(rd) = std::fs::read_dir(cache_dir().join("photos")) else { return };
    let files: Vec<(PathBuf, u64, SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (e.path(), m.len(), m.modified().unwrap_or(UNIX_EPOCH)))
        })
        .collect();
    for p in evict_plan(&files, reserved, CACHE_CAP) {
        let _ = std::fs::remove_file(&p);
        trace(&format!("news: photo cache over 20 MB, removed {}", p.display()));
    }
}

/// Whole or not at all: a crash never leaves half a file.
fn write_atomic(path: &Path, bytes: &[u8]) -> bool {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    ah_platform::files::replace(path, bytes).is_ok()
}

// ------------------------------------------------------------ the network

/// rustls on *ring*, as ureq itself uses it. rustls 0.23.48 marks ring's
/// provider deprecated because it has no post-quantum key exchange; that
/// protects secrets recorded today against tomorrow's computers, and the
/// news is a public file. The other provider (aws-lc-rs) would build a large
/// C library with cmake for it.
#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn agent(https: bool) -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    static H: OnceLock<ureq::Agent> = OnceLock::new();
    let make = |https_only: bool| {
        use ureq::tls::{RootCerts, TlsConfig};
        ureq::Agent::config_builder()
            // the app's name only: no version, no ID
            .user_agent(crate::brand::NAME)
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(https_only)
            .max_idle_connections(0)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(RECV_TIMEOUT))
            .timeout_recv_body(Some(TOTAL_TIMEOUT))
            .timeout_global(Some(TOTAL_TIMEOUT))
            .tls_config(
                TlsConfig::builder()
                    // the system's own certificates (updated with it)
                    .root_certs(RootCerts::PlatformVerifier)
                    .unversioned_rustls_crypto_provider(ring_provider())
                    .build(),
            )
            .build()
            .new_agent()
    };
    if https { A.get_or_init(|| make(true)) } else { H.get_or_init(|| make(false)) }
}

/// One plain GET: status 200 and at most `limit` bytes, or an error. The
/// body is read in pieces and `alive` is asked between them, so switching
/// News off ends a slow download within about a second; a server that sends
/// nothing at all is cut by the receive timeouts.
fn http_get(url: &str, limit: u64, alive: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    if !alive() {
        return Err("stopped (News off)".into());
    }
    let https = url.starts_with("https://");
    let mut resp = agent(https).get(url).call().map_err(|e| e.to_string())?;
    if resp.status() != 200 {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let mut r = resp.body_mut().with_config().limit(limit).reader();
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        if !alive() {
            return Err("stopped (News off)".into());
        }
        let n = r.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// The bytes at `url` for this source: a GET, or (file tests) the file of
/// that name next to the feed.
fn get(src: &Source, url: &str, limit: u64, alive: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    match &src.fetch {
        Fetch::Http(_) => http_get(url, limit, alive),
        Fetch::File(feed) => {
            let (_, path) = parse_url(url).ok_or("bad address")?;
            let name = path.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
            if name.is_empty() || name.starts_with('.') {
                return Err("no file name".into());
            }
            let p = feed.parent().unwrap_or(Path::new("/")).join(name);
            let mut out = Vec::new();
            std::fs::File::open(&p).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
            if out.len() as u64 > limit {
                return Err("too large".into());
            }
            Ok(out)
        }
    }
}

/// A decoded photo, scaled down to the size it is shown at.
pub struct Photo {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Decode WebP, JPEG or PNG and fill `w` x `h` (cropped, as `cover` does in
/// CSS), within safe limits.
pub fn decode(bytes: &[u8], w: u32, h: u32) -> Option<Photo> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    if !matches!(r.format(), Some(image::ImageFormat::WebP | image::ImageFormat::Jpeg | image::ImageFormat::Png)) {
        return None;
    }
    let mut lim = image::Limits::default();
    lim.max_image_width = Some(8192);
    lim.max_image_height = Some(8192);
    lim.max_alloc = Some(256 * 1024 * 1024);
    r.limits(lim);
    let img = r.decode().ok()?;
    let img = img.resize_to_fill(w.max(1), h.max(1), image::imageops::FilterType::CatmullRom);
    let rgba = img.to_rgba8();
    Some(Photo { w: rgba.width(), h: rgba.height(), rgba: rgba.into_raw() })
}

pub enum Job {
    Feed,
    Photo { url: String, w: u32, h: u32 },
}

pub enum Done {
    /// A good copy (already written to the cache), or None.
    Feed(Option<Feed>),
    Photo { url: String, photo: Option<Photo> },
}

/// The one background thread for the feed and its photos. `stop` drops
/// everything queued and every answer still on its way at once.
pub struct Worker {
    src: Source,
    tx: Option<Sender<(u64, Job)>>,
    done_tx: Sender<(u64, Done)>,
    rx: Receiver<(u64, Done)>,
    generation: Arc<AtomicU64>,
}

impl Worker {
    pub fn new(src: Source) -> Self {
        let (done_tx, rx) = channel();
        Self { src, tx: None, done_tx, rx, generation: Arc::new(AtomicU64::new(1)) }
    }

    pub fn send(&mut self, job: Job) {
        if self.tx.is_none() {
            let (tx, rx) = channel::<(u64, Job)>();
            let (src, done, generation) = (self.src.clone(), self.done_tx.clone(), self.generation.clone());
            let spawned = std::thread::Builder::new().name("ah-news".into()).spawn(move || {
                for (g, job) in rx {
                    if g != generation.load(Ordering::Acquire) {
                        continue;
                    }
                    let alive = || g == generation.load(Ordering::Acquire);
                    let out = match job {
                        Job::Feed => Done::Feed(run_feed(&src, &alive)),
                        Job::Photo { url, w, h } => {
                            let photo = run_photo(&src, &url, w, h, &alive);
                            Done::Photo { url, photo }
                        }
                    };
                    if g == generation.load(Ordering::Acquire) && done.send((g, out)).is_err() {
                        break;
                    }
                }
            });
            if spawned.is_err() {
                return;
            }
            self.tx = Some(tx);
        }
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send((self.generation.load(Ordering::Acquire), job));
        }
    }

    /// The next answer of the current generation.
    pub fn try_recv(&self) -> Option<Done> {
        let g = self.generation.load(Ordering::Acquire);
        while let Ok((og, d)) = self.rx.try_recv() {
            if og == g {
                return Some(d);
            }
        }
        None
    }

    /// News switched off: nothing queued runs, nothing on its way lands.
    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

fn run_feed(src: &Source, alive: &dyn Fn() -> bool) -> Option<Feed> {
    let bytes = match &src.fetch {
        Fetch::Http(url) => http_get(url, FEED_MAX_BYTES, alive),
        Fetch::File(p) => std::fs::read(p).map_err(|e| e.to_string()),
    };
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) => {
            trace(&format!("news: check failed ({e}); the last good copy stays"));
            return None;
        }
    };
    match validate(&bytes, &src.origin) {
        // switched off meanwhile: nothing is kept
        Some(_) if !alive() => None,
        Some(feed) => {
            let ok = write_atomic(&feed_path(), &bytes);
            trace(&format!("news: good copy, {} reviews{} (cached: {ok})", feed.items.len(), if feed.announcement.is_some() { " and an announcement" } else { "" }));
            Some(feed)
        }
        None => {
            let head: String = String::from_utf8_lossy(&bytes[..bytes.len().min(40)]).chars().filter(|c| !c.is_control()).collect();
            trace(&format!("news: not a v1 feed ({} bytes, starts {head:?}); ignored, the last good copy stays", bytes.len()));
            None
        }
    }
}

fn run_photo(src: &Source, url: &str, w: u32, h: u32, alive: &dyn Fn() -> bool) -> Option<Photo> {
    // the one-host rule, once more at the door
    if !same_origin(url, &src.origin) {
        return None;
    }
    let path = photo_path(url);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Some(p) = decode(&bytes, w, h) {
            return Some(p);
        }
        let _ = std::fs::remove_file(&path);
    }
    let bytes = match get(src, url, PHOTO_MAX_BYTES, alive) {
        Ok(b) => b,
        Err(e) => {
            trace(&format!("news: photo {url} failed ({e})"));
            return None;
        }
    };
    // only a real picture is kept (never a captcha page), and nothing once
    // News is off
    let p = decode(&bytes, w, h)?;
    if alive() && write_atomic(&path, &bytes) {
        enforce_cap();
    }
    Some(p)
}

// ------------------------------------------------------------ links

static DRY: AtomicBool = AtomicBool::new(false);

/// Scripted test runs never open a browser (it would open on the desktop the
/// test runs at): links are written to the trace and to `AH_NEWS_OPEN_LOG`.
pub fn set_dry_run(on: bool) {
    DRY.store(on, Ordering::Release);
}

/// Open `url` in the default browser. On its own thread: the UI never waits
/// on the desktop.
pub fn open_link(url: &str) {
    open_in_browser(url);
}

fn open_in_browser(url: &str) {
    trace(&format!("news: open {url}"));
    if DRY.load(Ordering::Acquire) {
        if let Some(log) = std::env::var_os("AH_NEWS_OPEN_LOG") {
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
                let _ = writeln!(f, "{url}");
            }
        }
        return;
    }
    let url = url.to_string();
    let _ = std::thread::Builder::new().name("ah-open".into()).spawn(move || {
        if let Err(e) = ah_platform::open::link(&url) {
            eprintln!("ah-player: open {url}: {e}");
        }
    });
}

/// A review from the feed: only https, on the feed's own origin.
pub fn open_review(url: &str, src: &Source) -> bool {
    let ok = same_origin(url, &src.origin) && src.origin.scheme == "https";
    if ok {
        open_in_browser(url);
    } else {
        trace(&format!("news: refused to open {url}"));
    }
    ok
}

/// An announcement's link (a store page lives elsewhere): https only.
pub fn open_external(url: &str) -> bool {
    let ok = https_url(url);
    if ok {
        open_in_browser(url);
    } else {
        trace(&format!("news: refused to open {url}"));
    }
    ok
}

/// The site itself (brand.rs, no feed needed).
pub fn open_site() {
    open_in_browser(crate::brand::WEBSITE);
}

// ------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Origin {
        parse_url("https://www.audiophile-heaven.com/x").unwrap().0
    }

    fn review(i: usize, host: &str, date: &str) -> String {
        format!(
            r#"{{"id": "r{i}", "kind": "review", "title": "Review {i}", "subtitle": "IEMs", "image": "https://{host}/wp-content/uploads/p{i}-768x432.webp", "url": "https://{host}/2026/11/r{i}.html", "date": "{date}"}}"#
        )
    }

    fn feed(n: usize) -> String {
        let items: Vec<String> = (0..n).map(|i| review(i, "www.audiophile-heaven.com", "2026-11-24")).collect();
        format!(r#"{{"v": 1, "updated": "2026-12-03T10:00:00Z", "news": [{}]}}"#, items.join(","))
    }

    #[test]
    fn urls_and_origins() {
        let (o, p) = parse_url("https://WWW.Audiophile-Heaven.com/2026/11/a.html?x=1").unwrap();
        assert_eq!(o, site());
        assert_eq!(p, "/2026/11/a.html?x=1");
        assert_eq!(o.label(), "audiophile-heaven.com");
        assert!(parse_url("ftp://x.com/").is_none());
        assert!(parse_url("https://user@x.com/").is_none());
        assert!(parse_url("https://x.com:0/").is_none());
        assert!(parse_url("https://x .com/").is_none());
        assert!(parse_url("javascript:alert(1)").is_none());
        let (l, _) = parse_url("http://127.0.0.1:8947/feed.json").unwrap();
        assert_eq!((l.scheme, l.host.as_str(), l.port), ("http", "127.0.0.1", Some(8947)));
        assert!(same_origin("https://www.audiophile-heaven.com/", &site()));
        assert!(!same_origin("https://audiophile-heaven.com/", &site()), "another host, even the bare domain");
        assert!(!same_origin("http://www.audiophile-heaven.com/", &site()), "plain http is another origin");
        assert!(!same_origin("https://www.audiophile-heaven.com:8443/", &site()));
    }

    #[test]
    fn the_override_takes_local_feeds_only() {
        assert!(matches!(source_from_override("/tmp/feed.json").map(|s| s.fetch), Some(Fetch::File(_))));
        assert_eq!(source_from_override("/tmp/feed.json").unwrap().origin, site());
        assert!(source_from_override("http://127.0.0.1:8947/feed.json").is_some());
        assert!(source_from_override("http://localhost:8947/feed.json").is_some());
        assert!(source_from_override("http://127.0.0.1/feed.json").is_none(), "a port is required");
        assert!(source_from_override("https://www.audiophile-heaven.com/feed.json").is_none());
        assert!(source_from_override("http://192.168.1.2:80/feed.json").is_none());
        assert!(source_from_override("feed.json").is_none());
        assert!(source_from_url("http://www.audiophile-heaven.com/feed.json").is_none(), "production is https only");
    }

    #[test]
    fn a_v1_feed_validates() {
        let f = validate(feed(5).as_bytes(), &site()).expect("v1");
        assert_eq!(f.items.len(), 5);
        assert_eq!(f.items[0].meta(), "IEMs · 24 Nov 2026");
        assert!(f.announcement.is_none());
        // ten is the most
        assert_eq!(validate(feed(10).as_bytes(), &site()).unwrap().items.len(), 10);
        // an empty list is a valid (empty) feed
        assert_eq!(validate(br#"{"v": 1, "news": []}"#, &site()).unwrap().items.len(), 0);
    }

    #[test]
    fn anything_else_is_rejected() {
        let o = site();
        // another version
        assert!(validate(feed(3).replace(r#""v": 1"#, r#""v": 2"#).as_bytes(), &o).is_none());
        assert!(validate(feed(3).replace(r#""v": 1"#, r#""v": "1""#).as_bytes(), &o).is_none());
        // a web page in place of the file, sent with status 200
        let html = b"<!DOCTYPE html><html><head><title>A page</title></head><body>words</body></html>";
        assert!(validate(html, &o).is_none());
        // a cut-off download
        let full = feed(5);
        assert!(validate(&full.as_bytes()[..full.len() / 2], &o).is_none());
        // eleven items
        assert!(validate(feed(11).as_bytes(), &o).is_none());
        // no news list, or not an object
        assert!(validate(br#"{"v": 1}"#, &o).is_none());
        assert!(validate(b"[1, 2, 3]", &o).is_none());
        assert!(validate(b"", &o).is_none());
        // a list where nothing is usable
        let bad: Vec<String> = (0..3).map(|i| review(i, "evil.example", "2026-11-24")).collect();
        assert!(validate(format!(r#"{{"v": 1, "news": [{}]}}"#, bad.join(",")).as_bytes(), &o).is_none());
    }

    #[test]
    fn another_hosts_url_is_dropped() {
        let o = site();
        let items = [
            review(0, "www.audiophile-heaven.com", "2026-11-24"),
            review(1, "evil.example", "2026-11-23"),
            // a photo elsewhere: the review stays, the photo is never fetched
            review(2, "www.audiophile-heaven.com", "2026-11-22").replace(
                "https://www.audiophile-heaven.com/wp-content/uploads/p2-768x432.webp",
                "https://cdn.example/p2.webp",
            ),
            // missing date, bad date, missing title, another kind
            review(3, "www.audiophile-heaven.com", "2026-11-22").replace(r#", "date": "2026-11-22""#, ""),
            review(4, "www.audiophile-heaven.com", "2026-02-30"),
            review(5, "www.audiophile-heaven.com", "2026-11-22").replace(r#""title": "Review 5", "#, ""),
            review(6, "www.audiophile-heaven.com", "2026-11-22").replace(r#""kind": "review""#, r#""kind": "video""#),
            // a duplicate id
            review(0, "www.audiophile-heaven.com", "2026-11-21"),
        ];
        let f = validate(format!(r#"{{"v": 1, "news": [{}]}}"#, items.join(",")).as_bytes(), &o).unwrap();
        let ids: Vec<&str> = f.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["r0", "r2"]);
        assert!(f.items[0].image.is_some());
        assert!(f.items[1].image.is_none());
    }

    #[test]
    fn text_is_cleaned() {
        assert_eq!(clean("  Kiwi\u{202E} Ears\n\tStardust \u{0007}", 100), "Kiwi Ears Stardust");
        assert_eq!(clean(&"a".repeat(300), 10).chars().count(), 10);
        assert!(clean(&"a".repeat(300), 10).ends_with('…'));
        // review titles keep their own casing
        assert_eq!(clean("FiiO Jade Audio LEVEL 1 Review", 200), "FiiO Jade Audio LEVEL 1 Review");
    }

    #[test]
    fn dates() {
        let d = Date::parse("2026-11-24").unwrap();
        assert_eq!(d.ymd(), (2026, 11, 24));
        assert_eq!(d.label(), "24 Nov 2026");
        assert_eq!(Date::parse("2026-12-03T10:00:00Z"), Date::from_ymd(2026, 12, 3));
        assert!(Date::parse("2026-13-01").is_none());
        assert!(Date::parse("2026-11-2").is_none());
        assert!(Date::parse("24 Nov 2026").is_none());
        assert_eq!(Date::from_ymd(1970, 1, 1), Some(Date(0)));
        assert_eq!(Date::from_ymd(2024, 2, 29).unwrap().ymd(), (2024, 2, 29));
        for days in [0, 59, 60, 365, 10957, 20426, 20790] {
            let (y, m, dd) = Date(days).ymd();
            assert_eq!(Date::from_ymd(y, m, dd), Some(Date(days)));
        }
    }

    #[test]
    fn one_check_a_day() {
        let t = 1_800_000_000;
        assert!(fetch_due(None, t));
        assert!(!fetch_due(Some(t), t));
        assert!(!fetch_due(Some(t), t + CHECK_EVERY - 1));
        assert!(fetch_due(Some(t), t + CHECK_EVERY));
        // the clock went back an hour: still not due
        assert!(!fetch_due(Some(t), t - 3600));
        // ... by more than a day: a check is allowed
        assert!(fetch_due(Some(t), t - CHECK_EVERY - 1));
    }

    #[test]
    fn what_counts_as_new() {
        let f = validate(
            format!(
                r#"{{"v": 1, "news": [{}, {}, {}]}}"#,
                review(0, "www.audiophile-heaven.com", "2026-11-24"),
                review(1, "www.audiophile-heaven.com", "2026-11-19"),
                review(2, "www.audiophile-heaven.com", "2026-11-18")
            )
            .as_bytes(),
            &site(),
        )
        .unwrap();
        let today = Date::parse("2026-12-03").unwrap();
        // first start: the last 14 days (19 Nov to 3 Dec)
        let n = new_ids(&f.items, None, today);
        assert!(n.contains("r0") && n.contains("r1") && !n.contains("r2"));
        // later: what arrived since the list was last seen
        let seen = vec!["r1".to_string(), "r2".to_string()];
        let n = new_ids(&f.items, Some(&seen), today);
        assert_eq!(n.len(), 1);
        assert!(n.contains("r0"));
        let all = vec!["r0".to_string(), "r1".to_string(), "r2".to_string()];
        assert!(new_ids(&f.items, Some(&all), today).is_empty());
    }

    #[test]
    fn the_announcement_window_and_dismissal() {
        let json = r#"{"v": 1, "news": [], "announcement": {"id": "a-launch", "title": "Something New",
            "text": "A few words about it.", "image": "https://www.audiophile-heaven.com/card.jpg",
            "links": [{"label": "Store page", "url": "https://store.example/new"}, {"label": "Website", "url": "http://plain.example/"},
                      {"label": "Third", "url": "https://x.example/"}, {"label": "Fourth", "url": "https://y.example/"}],
            "show_from": "2026-12-01", "show_until": "2026-12-31"}}"#;
        let a = validate(json.as_bytes(), &site()).unwrap().announcement.unwrap();
        // https links only, two at most
        assert_eq!(a.links.iter().map(|l| l.label.as_str()).collect::<Vec<_>>(), ["Store page", "Third"]);
        assert!(a.image.is_some());
        let d = |s| Date::parse(s).unwrap();
        assert!(!announcement_due(&a, d("2026-11-30"), &[]));
        assert!(announcement_due(&a, d("2026-12-01"), &[]));
        assert!(announcement_due(&a, d("2026-12-31"), &[]));
        assert!(!announcement_due(&a, d("2027-01-01"), &[]));
        assert!(!announcement_due(&a, d("2026-12-04"), &["a-launch".to_string()]));
        assert!(announcement_due(&a, d("2026-12-04"), &["another".to_string()]));
        // a window that ends before it begins, or no window: no announcement
        let bad = json.replace(r#""show_until": "2026-12-31""#, r#""show_until": "2026-11-01""#);
        assert!(validate(bad.as_bytes(), &site()).unwrap().announcement.is_none());
        let none = json.replace(r#", "show_until": "2026-12-31""#, "");
        assert!(validate(none.as_bytes(), &site()).unwrap().announcement.is_none());
        // art on another host is never fetched: the card can never show
        let elsewhere = json.replace("https://www.audiophile-heaven.com/card.jpg", "https://cdn.example/card.jpg");
        assert!(validate(elsewhere.as_bytes(), &site()).unwrap().announcement.unwrap().image.is_none());
    }

    #[test]
    fn the_cache_keeps_under_its_cap() {
        let t = |s: u64| UNIX_EPOCH + Duration::from_secs(s);
        let mb = 1024 * 1024;
        let files = vec![
            (PathBuf::from("c"), 6 * mb, t(300)),
            (PathBuf::from("a"), 6 * mb, t(100)),
            (PathBuf::from("b"), 6 * mb, t(200)),
            (PathBuf::from("d"), 6 * mb, t(400)),
        ];
        // 24 MB + a small feed: the oldest goes
        assert_eq!(evict_plan(&files, 10 * 1024, CACHE_CAP), vec![PathBuf::from("a")]);
        // with a larger feed kept: the two oldest
        assert_eq!(evict_plan(&files, 3 * mb, CACHE_CAP), vec![PathBuf::from("a"), PathBuf::from("b")]);
        // under the cap: nothing
        assert!(evict_plan(&files[..2], 0, CACHE_CAP).is_empty());
        // exactly at the cap: nothing
        assert!(evict_plan(&[(PathBuf::from("x"), CACHE_CAP, t(1))], 0, CACHE_CAP).is_empty());
    }

    #[test]
    fn photos_decode_and_scale_down() {
        // a 40 x 20 PNG, filled to a 12 x 12 square
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 40, 20);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&vec![200u8; 40 * 20 * 4]).unwrap();
        }
        let p = decode(&png, 12, 12).unwrap();
        assert_eq!((p.w, p.h, p.rgba.len()), (12, 12, 12 * 12 * 4));
        // an HTML page is not a photo
        assert!(decode(b"<!DOCTYPE html><html></html>", 12, 12).is_none());
    }
}
