// SPDX-License-Identifier: GPL-3.0-or-later
//! News from Audiophile Heaven on the start screen, its "why", and the
//! one-time announcement card. The feed, its rules and its thread live in
//! `news.rs`; the settings and About rows read [`App::news_about`] and
//! [`App::news_last_checked`].
//!
//! - The start card is laid out once, when the start screen appears, from
//!   the last good copy on disk: with three or more reviews it is 1056 wide
//!   with the news on the right; otherwise it is exactly the card without
//!   news. It never changes size while it shows; a newer list cross-dissolves
//!   in place. Only the user's own actions (News switched off or on, a window
//!   too narrow for both halves) move it, on the spring, from rest.
//! - A review counts as new on the first start when it is from the last 14
//!   days, later when it arrived since the list was last seen. Opening one
//!   clears its dot at once (it fades out on the fall); the others clear at
//!   the next visit.
//! - The announcement card shows once per announcement id, half a second
//!   after the start screen settles, only with its art in the cache, never
//!   over a video (a paused one too), never as a notification, never with a
//!   sound. Any button, or Esc, ends it for good.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ah_motion::{Motion, omega};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};

use crate::app::App;
use crate::news::{self, Announcement, Done, Feed, Item, Job, Source, State, Worker};
use crate::trace::trace;
use crate::{NewsRow, PlayerWindow};

/// Why the player shows news (a program that shows its maker's own things has to explain why):
/// beside "Latest Reviews", in the switch's "?" help and in About. The
/// site's voice, no pleading.
pub const WHY: &str = "The player is free and open source, with no ads from anyone else and no tracking. \
Audiophile Heaven makes it, and showing its newest reviews and its own work here is how the player pays its way. \
Like any website visit, the site sees your internet address; nothing else is sent. \
You can turn this off any time in Settings, Window And Files.";

/// Row photos are 112 x 63; decoded at twice that for HiDPI.
const ROW_PHOTO: (u32, u32) = (224, 126);
/// The card's art is 720 x 405; twice that.
const ART: (u32, u32) = (1440, 810);
/// The card comes half a second after the start screen settles.
const CARD_DELAY: Duration = Duration::from_millis(500);
/// A newer list cross-dissolves in about 0.25 s, from rest.
const SWAP_OMEGA: f32 = 26.0;
/// The card rises on the reveal spring (done in about 0.35 s); the dim
/// ramps in over about 0.3 s; both leave on a 0.25 s fall.
const CARD_OMEGA: f32 = 19.0;
const DIM_OMEGA: f32 = 22.0;
const CARD_FALL_S: f32 = 0.25;
/// The news half fades out on a fall this long.
const HALF_FALL_S: f32 = 0.2;

pub struct NewsView {
    pub src: Option<Source>,
    /// The last good copy.
    pub feed: Option<Feed>,
    pub state: State,
    worker: Option<Worker>,
    feed_in_flight: bool,
    /// The rows of this appearance of the start screen (empty: no spot).
    shown: Vec<Item>,
    /// The rows a newer list replaces while it dissolves in.
    old: Vec<Item>,
    /// New this visit; the dot's place stays for the visit (no reflow).
    dots: HashSet<String>,
    dot_space: HashSet<String>,
    seen_marked: bool,
    rows: Rc<VecModel<NewsRow>>,
    old_rows: Rc<VecModel<NewsRow>>,
    photos: HashMap<String, Image>,
    /// Photos asked for (or failed) this session.
    asked: HashSet<String>,
    /// The news half: the card's width (spring) and the half's opacity.
    pub open: Motion,
    pub alpha: Motion,
    pub swap: Motion,
    laid_out: bool,
    pub why: bool,
    // the announcement card
    pub card: Motion,
    pub dim: Motion,
    card_id: Option<String>,
    card_links: Vec<String>,
    card_leaving: bool,
    card_done: bool,
    settled_since: Option<Instant>,
    art: Option<(String, Image)>,
}

impl NewsView {
    pub fn new() -> Self {
        let src = news::source();
        let feed = src.as_ref().and_then(news::load_cached);
        Self {
            src,
            feed,
            state: State::load(),
            worker: None,
            feed_in_flight: false,
            shown: Vec::new(),
            old: Vec::new(),
            dots: HashSet::new(),
            dot_space: HashSet::new(),
            seen_marked: false,
            rows: Rc::new(VecModel::default()),
            old_rows: Rc::new(VecModel::default()),
            photos: HashMap::new(),
            asked: HashSet::new(),
            open: Motion::new(0.0),
            alpha: Motion::new(0.0),
            swap: Motion::new(1.0),
            laid_out: false,
            why: false,
            card: Motion::new(0.0),
            dim: Motion::new(0.0),
            card_id: None,
            card_links: Vec::new(),
            card_leaving: false,
            card_done: false,
            settled_since: None,
            art: None,
        }
    }

    fn row(&self, it: &Item) -> NewsRow {
        let photo = it.image.as_ref().and_then(|u| self.photos.get(u));
        NewsRow {
            title: it.title.as_str().into(),
            meta: it.meta().into(),
            dot: self.dots.contains(&it.id),
            dot_space: self.dot_space.contains(&it.id),
            photo: photo.cloned().unwrap_or_default(),
            has_photo: photo.is_some(),
        }
    }

    fn worker(&mut self) -> Option<&mut Worker> {
        let src = self.src.clone()?;
        Some(self.worker.get_or_insert_with(|| Worker::new(src)))
    }

    fn ask_photo(&mut self, url: &str, size: (u32, u32)) {
        if self.asked.insert(url.to_string()) {
            let url = url.to_string();
            if let Some(w) = self.worker() {
                w.send(Job::Photo { url, w: size.0, h: size.1 });
            }
        }
    }
}

impl Default for NewsView {
    fn default() -> Self {
        Self::new()
    }
}

/// How many reviews fit beside the left half: as many rows of 80 as its
/// height holds, 3 to 5; fewer than 3 in the feed, none.
pub fn rows_for(recent: usize, items: usize) -> usize {
    if items < 3 {
        return 0;
    }
    let left = 150 + 48 * recent.max(1);
    ((left.saturating_sub(54)) / 80).clamp(3, 5).min(items)
}

fn image(p: news::Photo) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p.rgba, p.w, p.h))
}

impl App {
    /// News is on and has an address.
    pub fn news_on(&self) -> bool {
        self.settings.news && self.news.src.is_some()
    }

    /// The host the hint and the spot name: the feed's, else the site's.
    pub fn news_host(&self) -> String {
        match self.news.src.as_ref() {
            Some(s) => s.origin.label(),
            None => news::parse_url(crate::brand::WEBSITE).map(|(o, _)| o.label()).unwrap_or_default(),
        }
    }

    /// Before the first frame: the models, the why, and (when the start
    /// screen is what opens) its rows from the last good copy.
    pub fn news_init(&mut self, ui: &PlayerWindow) {
        ui.set_news_rows(ModelRc::from(self.news.rows.clone()));
        ui.set_news_old(ModelRc::from(self.news.old_rows.clone()));
        ui.set_why_text(WHY.into());
        ui.set_news_host(self.news_host().into());
        if self.opts.files.is_empty() {
            self.news_latch(ui);
        }
    }

    /// The start screen appears: its rows are chosen now and kept while it
    /// shows.
    fn news_latch(&mut self, ui: &PlayerWindow) {
        let items: Vec<Item> = if self.news_on() { self.news.feed.as_ref().map(|f| f.items.clone()).unwrap_or_default() } else { Vec::new() };
        let n = rows_for(ui.get_recent().row_count(), items.len());
        let shown: Vec<Item> = items.into_iter().take(n).collect();
        let fresh = news::new_ids(&shown, self.news.state.seen.as_deref(), news::today());
        self.news.dots = fresh.clone();
        self.news.dot_space = fresh;
        self.news.seen_marked = false;
        self.news.shown = shown;
        self.news.old.clear();
        let rows: Vec<NewsRow> = self.news.shown.iter().map(|i| self.news.row(i)).collect();
        self.news.rows.set_vec(rows);
        self.news.old_rows.set_vec(Vec::new());
        self.news.swap.snap(1.0);
        ui.set_news_count(n as i32);
        trace(&format!("news: start screen with {n} review(s), {} new", self.news.dots.len()));
    }

    /// The window holds both halves (the spot also hides in a narrow one).
    fn news_fits(&self, ui: &PlayerWindow) -> bool {
        let s = ui.window().size().to_logical(ui.window().scale_factor());
        let d = ui.get_d();
        let m = ui.get_recent().row_count().max(1) as f32;
        let n = self.news.shown.len() as f32;
        let h = (150.0 + 48.0 * m).max(54.0 + 80.0 * n) * d;
        1056.0 * d <= s.width - 48.0 && h <= s.height - 48.0
    }

    /// Housekeeping (every 10 ms, never on the render path): the thread's
    /// answers, the daily check, photos for the rows on screen, the card.
    pub fn news_pump(&mut self, ui: &PlayerWindow) {
        if self.news.laid_out {
            self.news_targets(ui);
        }
        let mut answers = Vec::new();
        if let Some(w) = self.news.worker.as_ref() {
            while let Some(d) = w.try_recv() {
                answers.push(d);
            }
        }
        for d in answers {
            match d {
                Done::Feed(f) => {
                    self.news.feed_in_flight = false;
                    if let Some(f) = f {
                        self.news.state.last_good = Some(news::now_secs());
                        self.news.state.save();
                        self.news_arrived(ui, f);
                    }
                }
                Done::Photo { url, photo } => {
                    let Some(p) = photo else { continue };
                    let img = image(p);
                    if self.news.feed.as_ref().and_then(|f| f.announcement.as_ref()).and_then(|a| a.image.as_ref()) == Some(&url) {
                        self.news.art = Some((url.clone(), img.clone()));
                    }
                    self.news.photos.insert(url.clone(), img);
                    for (list, model) in [(&self.news.shown, &self.news.rows), (&self.news.old, &self.news.old_rows)] {
                        for (i, it) in list.iter().enumerate() {
                            if it.image.as_deref() == Some(url.as_str()) {
                                model.set_row_data(i, self.news.row(it));
                            }
                        }
                    }
                }
            }
        }
        if !self.news_on() {
            self.news_card_pump(ui);
            return;
        }
        let start = self.current.is_none();
        // photos for the rows on screen first: a slow site never holds the
        // cached ones back
        if start && self.news.open.target() > 0.5 {
            let urls: Vec<String> = self.news.shown.iter().filter_map(|i| i.image.clone()).collect();
            for u in urls {
                self.news.ask_photo(&u, ROW_PHOTO);
            }
        }
        // the card (its art from the cache is asked for before the check,
        // so a slow site never holds it back either)
        self.news_card_pump(ui);
        // one check a day at most, only while the start screen shows
        let now = news::now_secs();
        if start && !self.news.feed_in_flight && news::fetch_due(self.news.state.last_check, now) {
            self.news.state.last_check = Some(now);
            self.news.state.save();
            self.news.feed_in_flight = true;
            trace("news: daily check sent");
            if let Some(w) = self.news.worker() {
                w.send(Job::Feed);
            }
        }
    }

    /// A good copy arrived: the spot keeps its size; a newer list with
    /// enough reviews cross-dissolves in place.
    fn news_arrived(&mut self, ui: &PlayerWindow, f: Feed) {
        let n = self.news.shown.len();
        let changed = n > 0
            && f.items.len() >= n
            && f.items.iter().take(n).zip(self.news.shown.iter()).any(|(a, b)| a != b);
        self.news.feed = Some(f);
        if changed {
            let fresh: Vec<Item> = self.news.feed.as_ref().map(|f| f.items.iter().take(n).cloned().collect()).unwrap_or_default();
            let new = news::new_ids(&fresh, self.news.state.seen.as_deref(), news::today());
            self.news.dots.extend(new.iter().cloned());
            self.news.dot_space.extend(new);
            self.news.old = std::mem::replace(&mut self.news.shown, fresh);
            let old: Vec<NewsRow> = self.news.rows.iter().collect();
            self.news.old_rows.set_vec(old);
            let rows: Vec<NewsRow> = self.news.shown.iter().map(|i| self.news.row(i)).collect();
            self.news.rows.set_vec(rows);
            self.news.swap.snap(0.0);
            self.news.swap.spring_to(1.0, SWAP_OMEGA);
            if self.news.seen_marked {
                self.news_mark_seen();
            }
            trace("news: a newer list dissolves in");
        }
        let _ = ui;
        crate::settings_ui::refresh_open(self);
    }

    /// The list was seen: next time, only what arrives after it is new.
    fn news_mark_seen(&mut self) {
        let ids: Vec<String> = self.news.feed.as_ref().map(|f| f.items.iter().map(|i| i.id.clone()).collect()).unwrap_or_default();
        let seen = self.news.state.seen.get_or_insert_with(Vec::new);
        for id in ids {
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
        self.news.state.save();
        self.news.seen_marked = true;
    }

    /// Where the news half is heading. Run from the housekeeping timer as
    /// well as each frame: an idle start screen draws no frames, and a new
    /// target is what asks for them (App::animating).
    fn news_targets(&mut self, ui: &PlayerWindow) {
        // a file is open: the start screen has gone and stays gone (nothing
        // to do on the playback path)
        if self.news.laid_out && self.current.is_some() {
            return;
        }
        let want = self.news_on() && !self.news.shown.is_empty() && self.news_fits(ui);
        if !self.news.laid_out {
            // the first frame: laid out already; the card arrives on its own
            // start spring
            self.news.laid_out = true;
            let v = if want { 1.0 } else { 0.0 };
            self.news.open.snap(v);
            self.news.alpha.snap(v);
        } else if want && self.news.open.target() < 0.5 {
            self.news.open.spring_to(1.0, omega::REVEAL);
            self.news.alpha.spring_to(1.0, omega::REVEAL);
        } else if !want && self.news.open.target() > 0.5 {
            // the half fades out on the fall, the card narrows on the spring
            self.news.open.spring_to(0.0, omega::REVEAL);
            self.news.alpha.fall_to(0.0, HALF_FALL_S);
            self.news.why = false;
        }
        if want && !self.news.seen_marked && self.current.is_none() {
            self.news_mark_seen();
        }
    }

    /// Every frame (App::tick): the spot's springs and the card's.
    pub fn news_tick(&mut self, ui: &PlayerWindow, dt: f32) {
        self.news_targets(ui);
        for m in [&mut self.news.open, &mut self.news.alpha, &mut self.news.swap, &mut self.news.card, &mut self.news.dim] {
            m.step(dt);
        }
        // the card has gone: forget it for this session
        if self.news.card_leaving && self.news.card.is_settled() && self.news.card.value <= 0.0 {
            self.news.card_leaving = false;
            self.news.card_id = None;
            self.news.card_done = true;
            ui.set_ann_leaving(false);
        }
        let c = |m: &Motion| m.value.clamp(0.0, 1.0);
        ui.set_news_open(c(&self.news.open));
        ui.set_news_alpha(c(&self.news.alpha));
        ui.set_news_swap(c(&self.news.swap));
        ui.set_news_why(self.news.why);
        ui.set_ann_show(c(&self.news.card));
        ui.set_ann_dim(c(&self.news.dim));
    }

    pub fn news_animating(&self) -> bool {
        [&self.news.open, &self.news.alpha, &self.news.swap, &self.news.card, &self.news.dim].iter().any(|m| !m.is_settled())
    }

    /// A row clicked: the review opens at once; its dot fades out.
    pub fn news_open_row(&mut self, ui: &PlayerWindow, i: usize) {
        if self.news.why || self.news_card_up() {
            return;
        }
        let (Some(it), Some(src)) = (self.news.shown.get(i).cloned(), self.news.src.clone()) else { return };
        news::open_review(&it.url, &src);
        if self.news.dots.remove(&it.id) {
            self.news.rows.set_row_data(i, self.news.row(&it));
        }
        let _ = ui;
    }

    /// The "?" beside "Latest Reviews": the why grows open in place and
    /// folds away the same way.
    pub fn news_toggle_why(&mut self, ui: &PlayerWindow) {
        self.news.why = !self.news.why;
        ui.set_news_why(self.news.why);
        trace(&format!("news: why {}", if self.news.why { "open" } else { "closed" }));
    }

    /// Esc: the card first, then the why.
    pub fn news_escape(&mut self, ui: &PlayerWindow) -> bool {
        if self.news_card_up() {
            self.news_card_answer(ui, None);
            return true;
        }
        if self.news.why {
            self.news_toggle_why(ui);
            return true;
        }
        false
    }

    /// News switched on or off in the settings: off stops every request at
    /// once and ramps the spot and the card out; on brings the cached list
    /// back the same way, in reverse.
    pub fn news_set_enabled(&mut self, ui: &PlayerWindow) {
        if self.settings.news {
            if self.news.shown.is_empty() && self.current.is_none() {
                self.news_latch(ui);
            }
        } else {
            if let Some(w) = self.news.worker.as_ref() {
                w.stop();
            }
            self.news.feed_in_flight = false;
            // photos asked for but stopped may be asked again later
            self.news.asked.retain(|u| self.news.photos.contains_key(u));
            trace("news: off, every request stopped");
        }
        ui.set_news_host(self.news_host().into());
    }

    // ------------------------------------------------------------ the card

    pub fn news_card_up(&self) -> bool {
        self.news.card_id.is_some() && !self.news.card_leaving
    }

    fn news_card_pump(&mut self, ui: &PlayerWindow) {
        // the start screen went (a file opened) or News was switched off:
        // the card leaves, unanswered (it may come back at the next start)
        if self.news_card_up() && (self.current.is_some() || !self.news_on()) {
            self.news_card_leave(ui);
            return;
        }
        if self.news.card_id.is_some() || self.news.card_done || !self.news_on() || self.current.is_some() {
            self.news.settled_since = None;
            return;
        }
        let Some(a) = self.news.feed.as_ref().and_then(|f| f.announcement.clone()) else { return };
        let Some(art_url) = a.image.clone() else { return };
        if !news::announcement_due(&a, news::today(), &self.news.state.dismissed) {
            return;
        }
        // its art first, so the card never appears half-loaded
        if self.news.art.as_ref().is_none_or(|(u, _)| *u != art_url) {
            if let Some(img) = self.news.photos.get(&art_url).cloned() {
                self.news.art = Some((art_url.clone(), img));
            } else {
                self.news.ask_photo(&art_url, ART);
                return;
            }
        }
        // half a second after the start screen settles; never over a menu
        let settled = self.start_show.value >= 0.999 && self.start_show.is_settled() && self.menu.target() < 0.5;
        if !settled {
            self.news.settled_since = None;
            return;
        }
        let since = *self.news.settled_since.get_or_insert_with(Instant::now);
        if since.elapsed() < CARD_DELAY {
            return;
        }
        self.news_card_show(ui, &a);
    }

    fn news_card_show(&mut self, ui: &PlayerWindow, a: &Announcement) {
        let Some((_, art)) = self.news.art.clone() else { return };
        ui.set_ann_art(art);
        ui.set_ann_title(a.title.as_str().into());
        ui.set_ann_text(a.text.as_str().into());
        let labels: Vec<SharedString> = a.links.iter().map(|l| SharedString::from(l.label.as_str())).collect();
        ui.set_ann_links(ModelRc::new(VecModel::from(labels)));
        ui.set_ann_leaving(false);
        self.news.card_links = a.links.iter().map(|l| l.url.clone()).collect();
        self.news.card_id = Some(a.id.clone());
        self.news.card_leaving = false;
        self.news.why = false;
        self.news.card.snap(0.0);
        self.news.card.spring_to(1.0, CARD_OMEGA);
        self.news.dim.spring_to(1.0, DIM_OMEGA);
        trace(&format!("news: the {} card shows", a.id));
    }

    /// Any button, or Esc: the link (if any) opens at the click, the id is
    /// remembered for good, and the card falls away.
    pub fn news_card_answer(&mut self, ui: &PlayerWindow, link: Option<usize>) {
        if !self.news_card_up() {
            return;
        }
        if let Some(url) = link.and_then(|i| self.news.card_links.get(i).cloned()) {
            news::open_external(&url);
        }
        if let Some(id) = self.news.card_id.clone() {
            if !self.news.state.dismissed.contains(&id) {
                self.news.state.dismissed.push(id.clone());
                self.news.state.save();
            }
            trace(&format!("news: the {id} card answered ({})", match link { Some(i) => format!("link {i}"), None => "not now".into() }));
        }
        self.news_card_leave(ui);
    }

    fn news_card_leave(&mut self, ui: &PlayerWindow) {
        self.news.card_leaving = true;
        ui.set_ann_leaving(true);
        self.news.card.fall_to(0.0, CARD_FALL_S);
        self.news.dim.fall_to(0.0, CARD_FALL_S);
    }

    // ------------------------------------------------------------ settings and About

    /// About's reviews and the announcement's links: only with News on and a
    /// good copy cached (opening About fetches nothing).
    pub fn news_about(&self) -> (Vec<Item>, Option<Announcement>) {
        if !self.news_on() {
            return (Vec::new(), None);
        }
        match self.news.feed.as_ref() {
            Some(f) => (f.items.iter().take(5).cloned().collect(), f.announcement.clone().filter(|a| !a.links.is_empty())),
            None => (Vec::new(), None),
        }
    }

    /// The settings' read-only "Last checked": when the last good copy
    /// arrived.
    pub fn news_last_checked(&self) -> String {
        if self.news.src.is_none() {
            return "Not available yet".into();
        }
        // the last check, and when it brought nothing new (an error, the
        // web page in place of the file) the copy shown is older: say since when
        let st = &self.news.state;
        match (st.last_check, st.last_good) {
            (Some(c), Some(g)) if g + 60 < c => format!("{} · list from {}", news::when_label(c), news::when_label(g)),
            (Some(c), _) => news::when_label(c),
            (None, Some(g)) => news::when_label(g),
            (None, None) => "Not yet".into(),
        }
    }

    /// About: a review's "Read review".
    pub fn news_open_about_review(&self, i: usize) {
        let (items, _) = self.news_about();
        if let (Some(it), Some(src)) = (items.get(i), self.news.src.as_ref()) {
            news::open_review(&it.url, src);
        }
    }

    /// About: one of the announcement's links.
    pub fn news_open_about_link(&self, i: usize) {
        if let Some(l) = self.news_about().1.and_then(|a| a.links.get(i).cloned()) {
            news::open_external(&l.url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rows_for;

    #[test]
    fn rows_beside_the_left_half() {
        // nothing played, three reviews (the card grows to 294)
        assert_eq!(rows_for(0, 5), 3);
        // eight files, five reviews
        assert_eq!(rows_for(8, 10), 5);
        assert_eq!(rows_for(5, 10), 4);
        assert_eq!(rows_for(7, 10), 5);
        // fewer reviews than fit: all of them; fewer than three: no spot
        assert_eq!(rows_for(8, 4), 4);
        assert_eq!(rows_for(8, 2), 0);
        assert_eq!(rows_for(0, 0), 0);
    }
}
