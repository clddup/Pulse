use cpui::{Bitmap, Color, Font, FontWeight, IconName, Rect, Theme, Ui};
use pulse_core::{Process, ProcessKey, ProcessName, Snapshot};
use pulse_macos::diagnostics::BundleIcon;
use pulse_macos::{ICON_SIZE, THUMBNAIL_SIZE};
use std::{
    cell::OnceCell,
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

pub fn theme(dark: bool) -> Theme {
    let tone = |day, night| Color::hex(if dark { night } else { day });
    let mut t = if dark { Theme::dark() } else { Theme::light() }
        .with_font_size(13)
        .with_radius(8)
        .with_accent(tone(0x116ae3, 0x519cff));
    t.background = tone(0xf3f3f3, 0x292929);
    t.surface = tone(0xffffff, 0x1e1e1e);
    t.foreground = tone(0x202020, 0xeeeeee);
    t.muted = tone(0xe7e7e7, 0x343434);
    t.muted_foreground = tone(0x666666, 0xaeaeae);
    t.border = tone(0xd1d1d1, 0x424242);
    t.border_strong = tone(0xc8d0db, 0x454954);
    t.control_height_sm = 27.;
    t
}
// Window-local masks have a fixed palette, independent of process icon churn.
// Cache missing symbols too (older systems and non-main-thread UI tests).
pub fn symbol(
    ui: &mut Ui,
    name: &'static std::ffi::CStr,
    rgb: [u8; 3],
    fallback: IconName,
    points: f32,
) -> cpui::IconSource {
    // Match the backing pixels exactly: CPUI scales enlarged bitmaps by nearest neighbor.
    let side = (points * ui.scale_factor()).round() as u32;
    ui.local(("sf", name, rgb, side), || {
        pulse_macos::symbol_icon(name, rgb, side)
            .and_then(|pixels| Bitmap::from_rgba(side, side, pixels))
            .map(cpui::IconSource::Bitmap)
            .unwrap_or(fallback.into())
    })
}

/// CPUI uses the active label color on hover too. It must remain legible
/// both on the sliding selection and on the unselected track.
pub fn segmented(t: Theme) -> Theme {
    let dark = t.is_dark();
    let mut tabs = t;
    tabs.surface = Color::hex(if dark { 0x375d87 } else { 0xffffff });
    tabs.foreground = Color::hex(if dark { 0xffffff } else { 0x075bbf });
    tabs.muted_foreground = t.surface.mix(t.foreground, 0.87);
    tabs.muted = t.surface.mix(t.foreground, 0.075);
    tabs.shadow = Color::hex(0).alpha(0.16);
    tabs
}

/// Flatten table borders while inheriting the window's motion settings.
pub fn table(mut t: Theme) -> Theme {
    t.radius = 0.;
    t.border = t.border.alpha(0.);
    t
}

pub fn series(t: Theme) -> [Color; 2] {
    if t.is_dark() {
        [Color::hex(0x58afff), Color::hex(0xb395ff)]
    } else {
        [Color::hex(0x1275e7), Color::hex(0x8351e3)]
    }
}
// The table asks for identities, not paths. Resolve a small batch only in App::update.
const ICON_LIMIT: usize = 192;
// At most 128 KiB of offscreen RGBA, or 32 KiB under memory pressure.
const RECENT_BUNDLES: usize = 32;
const BUNDLE_GRACE: Duration = Duration::from_secs(10);
const ROW_ICON: f32 = 16.;
const RETRY_SAMPLES: u64 = 10;
const RETRIES_PER_SAMPLE: usize = 3;
const MAX_RETRY_SAMPLES: u64 = 60;
const MIB: u64 = 1024 * 1024;
const SCROLL_SETTLE: Duration = Duration::from_millis(85);
const ROW_SETTLE: Duration = Duration::from_millis(1100);
const NATIVE_STALL: Duration = Duration::from_millis(200);
const ICON_COOLDOWN: Duration = Duration::from_secs(10);

// A burst of transient processes can otherwise send synchronous icon requests
// into Launch Services while it is rebuilding its registration database.
#[derive(Default)]
struct IconGate {
    waiting: HashMap<ProcessKey, Instant>,
    blocked_until: Option<Instant>,
    live: bool,
    use_sample_wake: bool,
}
impl IconGate {
    fn delay(&mut self, key: ProcessKey, now: Instant) -> Option<Duration> {
        if !self.live {
            return None;
        }
        let ready = *self.waiting.entry(key).or_insert(now + ROW_SETTLE);
        self.blocked_until
            .unwrap_or(ready)
            .max(ready)
            .checked_duration_since(now)
            .filter(|d| !d.is_zero())
    }
    fn completed(&mut self, start: Instant, end: Instant) {
        if end.saturating_duration_since(start) >= NATIVE_STALL {
            self.blocked_until = Some(end + ICON_COOLDOWN);
        }
    }
    fn blocked(&self, now: Instant) -> bool {
        self.live && self.blocked_until.is_some_and(|t| t > now)
    }
}
#[derive(Default)]
struct ScrollActivity {
    offset: f32,
    last_move: Option<Instant>,
    moving: bool,
}
impl ScrollActivity {
    // A single jump (search, keyboard navigation) should resolve immediately.
    // Multiple layout passes for the same offset must not restart the timer.
    fn observe(&mut self, offset: f32, now: Instant) -> Option<Duration> {
        let elapsed = self
            .last_move
            .map_or(SCROLL_SETTLE, |t| now.saturating_duration_since(t));
        if offset != self.offset {
            self.moving = elapsed < SCROLL_SETTLE && (offset - self.offset).abs() >= 4.;
            self.offset = offset;
            self.last_move = Some(now);
            self.moving.then_some(SCROLL_SETTLE)
        } else if self.moving && elapsed < SCROLL_SETTLE {
            Some(SCROLL_SETTLE - elapsed)
        } else {
            self.moving = false;
            None
        }
    }
}
struct IconEntry {
    name: ProcessName,
    image: Option<Bitmap>,
    generation: u64,
    retry_after: u64,
}

// Move successful thumbnails between the viewport and a short return cache.
// Never retain paths or negative lookups for rows that have left the viewport.
#[derive(Default)]
struct BundleCache {
    current: HashMap<u64, Option<Bitmap>>,
    recent: VecDeque<(u64, Bitmap, Instant)>,
}

impl BundleCache {
    fn retain(&mut self, visible: impl Fn(u64) -> bool, compact: bool, now: Instant) {
        let limit = if compact {
            RECENT_BUNDLES / 4
        } else {
            RECENT_BUNDLES
        };
        while self.recent.len() > limit
            || self
                .recent
                .front()
                .is_some_and(|(_, _, at)| now.duration_since(*at) >= BUNDLE_GRACE)
        {
            self.recent.pop_front();
        }
        self.current.retain(|id, entry| {
            if visible(*id) {
                return true;
            }
            if let Some(image) = entry.take() {
                if self.recent.len() == limit {
                    self.recent.pop_front();
                }
                self.recent.push_back((*id, image, now));
            }
            false
        });
    }

    fn restore(&mut self, id: u64) {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.current.entry(id)
            && let Some(index) = self.recent.iter().position(|(key, _, _)| *key == id)
            && let Some((_, image, at)) = self.recent.remove(index)
            && at.elapsed() < BUNDLE_GRACE
        {
            slot.insert(Some(image));
        }
    }
}

// Show results and cache hits immediately. Only wait on new row lookups:
// coalesce typing and leave room for the previous frame's 100 ms idle timeout.
const SEARCH_SETTLE: Duration = Duration::from_millis(135);

#[derive(Default)]
struct IconSearch {
    query: String,
    until: Option<Instant>,
}

impl IconSearch {
    fn observe(&mut self, query: &str, now: Instant) {
        if self.query != query {
            self.query = query.to_owned();
            self.until = (!query.is_empty()).then_some(now + SEARCH_SETTLE);
        }
    }

    fn delay(&self, now: Instant) -> Option<Duration> {
        self.until.filter(|end| *end > now).map(|end| end - now)
    }

    fn request(&self, pending: &mut bool, ui: &mut Ui) {
        if let Some(delay) = self.delay(Instant::now()) {
            ui.request_repaint_after(delay);
        } else {
            Icons::request_resolution(pending, ui);
        }
    }
}

#[derive(Default)]
pub struct Icons {
    placeholder: OnceCell<Option<Bitmap>>,
    entries: HashMap<ProcessKey, IconEntry>,
    visible: Vec<ProcessKey>,
    bundles: BundleCache,
    search: IconSearch,
    visible_bundles: Vec<(u64, BundleIcon)>,
    scroll: ScrollActivity,
    retry_generation: Option<u64>,
    compact: bool,
    gate: IconGate,
    inspector: Option<ProcessKey>,
    // Never replace a list thumbnail with a downscaled inspector image.
    large: Option<(ProcessKey, IconEntry)>,
    wake_pending: bool,
    appearance: Option<(bool, f32)>,
    #[cfg(any(test, feature = "lifecycle-test"))]
    pub sample: Option<HashMap<&'static str, Bitmap>>,
}
impl Icons {
    pub fn prepare_placeholder(&self) {
        self.placeholder.get_or_init(|| {
            let side = pulse_macos::ICON_SIZE;
            Bitmap::from_rgba(side, side, pulse_macos::placeholder_icon()?)
        });
    }
    pub fn resolve(&mut self, s: &Snapshot, live: bool, period: Duration) {
        // Initial population, explicit searches and paused inspection must
        // not depend on another sample to fill the viewport.
        self.gate.live = live
            && !self.entries.is_empty()
            && !self
                .scroll
                .last_move
                .is_some_and(|t| t.elapsed() < ROW_SETTLE);
        self.gate.use_sample_wake = self.gate.live && period <= Duration::from_secs(1);
        self.gate
            .waiting
            .retain(|k, _| self.visible.contains(k) && s.get(*k).is_some());
        // Use the monitor's existing reading, not a syscall per frame. Leave
        // headroom for native image decoding and a spare window surface.
        if self.retry_generation != Some(s.generation) {
            let pid = std::process::id() as i32;
            if let Some(bytes) = s
                .rows
                .iter()
                .find(|p| p.key.pid == pid)
                .and_then(|p| p.memory.ok())
            {
                self.compact = bytes >= if self.compact { 30 * MIB } else { 34 * MIB };
            }
        }
        self.resolve_with(s, pulse_macos::application_icon);
    }
    // Only on a cache miss, after checking and loading the individual PID.
    // Helpers often have identical thumbnails. Share their immutable pixels
    // and renderer key without sharing identity, retry state or lookup results.
    fn thumbnail(&self, rgba: Vec<u8>) -> Option<Bitmap> {
        if let Some(existing) = self
            .entries
            .values()
            .filter_map(|e| e.image.as_ref())
            .find(|b| b.rgba() == rgba.as_slice())
        {
            return Some(existing.clone());
        }
        Bitmap::from_rgba(THUMBNAIL_SIZE, THUMBNAIL_SIZE, rgba)
    }
    fn resolve_inspector(
        &mut self,
        s: &Snapshot,
        load: &mut impl FnMut(ProcessKey, u32) -> Option<Vec<u8>>,
    ) -> bool {
        let Some(p) = self
            .inspector
            .filter(|k| k.reliable())
            .and_then(|k| s.get(k))
        else {
            self.large = None;
            return false;
        };
        let Ok(name) = &p.name else {
            self.large = None;
            return false;
        };
        if let Some((key, entry)) = &self.large
            && *key == p.key
            && entry.name == *name
            && (entry.image.is_some()
                || s.generation.saturating_sub(entry.generation) < entry.retry_after
                || self.gate.blocked(Instant::now()))
        {
            return false;
        }
        let start = Instant::now();
        let image =
            load(p.key, ICON_SIZE).and_then(|rgba| Bitmap::from_rgba(ICON_SIZE, ICON_SIZE, rgba));
        self.gate.completed(start, Instant::now());
        self.large = Some((
            p.key,
            IconEntry {
                name: name.clone(),
                image,
                generation: s.generation,
                retry_after: RETRY_SAMPLES,
            },
        ));
        true
    }
    fn resolve_with(
        &mut self,
        s: &Snapshot,
        mut load: impl FnMut(ProcessKey, u32) -> Option<Vec<u8>>,
    ) {
        self.wake_pending = false;
        self.entries.retain(|k, entry| {
            s.get(*k)
                .is_some_and(|p| p.name.as_ref() == Ok(&entry.name))
        });
        if self.entries.len() > 160 {
            self.entries
                .retain(|k, _| self.inspector == Some(*k) || self.visible.contains(k));
        }
        // Keep cheap negative entries. Dropping them would cause another
        // round of Launch Services lookups on every CPU sort.
        // Late AppKit registrations are common, but expiring all misses at
        // once makes the entire viewport wake and reload every tenth tick.
        // Keep old placeholders valid until their turn, oldest first.
        let mut due = Vec::new();
        if self.retry_generation != Some(s.generation) {
            self.retry_generation = Some(s.generation);
            if self.compact && !self.scroll.moving {
                self.entries.retain(|k, e| {
                    if e.image.is_none() {
                        return true;
                    }
                    if self.inspector == Some(*k) || self.visible.contains(k) {
                        e.generation = s.generation;
                    }
                    // Avoid re-decoding rows briefly displaced by a re-sort.
                    s.generation.saturating_sub(e.generation) < 4
                });
            }
            for k in &self.visible {
                if let Some(entry) = self.entries.get(k)
                    && entry.image.is_none()
                    && s.generation.saturating_sub(entry.generation) >= entry.retry_after
                {
                    due.push((entry.generation, *k));
                }
            }
            due.sort_unstable_by_key(|&(generation, _)| generation);
        }
        // Keep application thumbnails separate: a helper's detail row and
        // inspector must never inherit the icon of its enclosing bundle.
        if !self.scroll.moving {
            self.bundles.retain(
                |id| self.visible_bundles.iter().any(|(key, _)| *key == id),
                self.compact,
                Instant::now(),
            );
        }
        let limit = if self.compact { 4 } else { 12 };
        let mut pending = usize::from(self.resolve_inspector(s, &mut load));
        // A sampler or inspector wake can arrive before the search timer.
        if self.search.delay(Instant::now()).is_some() {
            return;
        }
        for (id, icon) in &self.visible_bundles {
            if pending == limit || self.gate.blocked(Instant::now()) {
                break;
            }
            self.bundles.current.entry(*id).or_insert_with(|| {
                pending += 1;
                let start = Instant::now();
                let pixels = icon.thumbnail();
                self.gate.completed(start, Instant::now());
                Bitmap::from_rgba(THUMBNAIL_SIZE, THUMBNAIL_SIZE, pixels?)
            });
        }
        for k in &self.visible {
            if self.entries.len() >= ICON_LIMIT || pending == limit {
                break;
            }
            if !k.reliable() || self.entries.contains_key(k) {
                continue;
            }
            let Some(name) = s.get(*k).and_then(|p| p.name.as_ref().ok()) else {
                continue;
            };
            let start = Instant::now();
            if self.inspector != Some(*k) && self.gate.delay(*k, start).is_some() {
                continue;
            }
            self.gate.waiting.remove(k);
            let image = load(*k, THUMBNAIL_SIZE).and_then(|rgba| self.thumbnail(rgba));
            self.gate.completed(start, Instant::now());
            self.entries.insert(
                *k,
                IconEntry {
                    name: name.clone(),
                    image,
                    generation: s.generation,
                    retry_after: RETRY_SAMPLES,
                },
            );
            pending += 1;
        }
        // Fresh visible requests take priority. Retrying in place keeps the
        // placeholder stable and never queues a repaint just to retry a miss.
        let retries = if self.compact { 1 } else { RETRIES_PER_SAMPLE };
        for (_, key) in due.into_iter().take(retries.min(limit - pending)) {
            let start = Instant::now();
            if self.gate.blocked(start) {
                break;
            }
            if self
                .entries
                .get(&key)
                .is_none_or(|entry| entry.generation == s.generation)
            {
                continue;
            }
            let image = load(key, THUMBNAIL_SIZE).and_then(|rgba| self.thumbnail(rgba));
            let entry = self.entries.get_mut(&key).unwrap();
            entry.image = image;
            self.gate.completed(start, Instant::now());
            entry.generation = s.generation;
            if self.inspector != Some(key) {
                entry.retry_after = (entry.retry_after * 2).min(MAX_RETRY_SAMPLES);
            }
        }
    }
    pub fn begin(&mut self, ui: &mut Ui, offset: f32, query: &str) {
        let now = Instant::now();
        self.search.observe(query, now);
        let appearance = (ui.theme().is_dark(), ui.scale_factor());
        if self.appearance != Some(appearance) {
            self.entries.clear();
            self.bundles = BundleCache::default();
            self.large = None;
            if self.inspector.is_some() {
                Self::request_resolution(&mut self.wake_pending, ui);
            }
            self.appearance = Some(appearance);
        }
        self.visible.clear();
        self.visible_bundles.clear();
        if let Some(delay) = self.scroll.observe(offset, now) {
            // Revisit the final viewport even when the sampler is paused.
            ui.request_repaint_after(delay);
        }
    }
    pub fn app_row(&mut self, ui: &mut Ui, p: &Process, bundle: Option<(u64, &BundleIcon)>) {
        if let Some((id, icon)) = bundle {
            let track = !self.scroll.moving && self.visible_bundles.len() < ICON_LIMIT;
            if track {
                self.visible_bundles.push((id, icon.clone()));
                self.bundles.restore(id);
            }
            match self.bundles.current.get(&id) {
                Some(Some(bitmap)) => {
                    ui.image(bitmap).size(ROW_ICON, ROW_ICON);
                    return;
                }
                None => {
                    if track {
                        let now = Instant::now();
                        if self.gate.live
                            && let Some(end) = self.gate.blocked_until.filter(|t| *t > now)
                        {
                            ui.request_repaint_after(end - now);
                        } else {
                            self.search.request(&mut self.wake_pending, ui);
                        }
                    }
                    self.draw(ui, p, false, ROW_ICON);
                    return;
                }
                Some(None) => {}
            }
        }
        self.row(ui, p);
    }
    pub fn row(&mut self, ui: &mut Ui, p: &Process) {
        let track = !self.scroll.moving && self.visible.len() < ICON_LIMIT - 1;
        if track {
            self.visible.push(p.key);
        }
        self.draw(ui, p, track, ROW_ICON);
    }
    pub fn inspector(&mut self, ui: &mut Ui, p: &Process, live: bool) {
        let key = live.then_some(p.key);
        if self.inspector != key {
            self.inspector = key;
            self.large = None;
            Self::request_resolution(&mut self.wake_pending, ui);
        }
        if let Some((target, entry)) = &self.large
            && *target == p.key
            && p.name.as_ref() == Ok(&entry.name)
            && let Some(image) = &entry.image
        {
            ui.image(image).size(46., 46.);
        } else {
            // While loading, or if the native lookup failed, keep the row's icon.
            self.draw(ui, p, false, 46.);
        }
    }
    fn request_resolution(pending: &mut bool, ui: &Ui) {
        // A wake runs update and repaints *both* windows. Opening the
        // inspector and missing its icon should enqueue only one wake.
        if !*pending {
            *pending = true;
            ui.waker().wake();
        }
    }
    fn draw(&mut self, ui: &mut Ui, p: &Process, track: bool, size: f32) {
        if let Some(image) = self.lookup(ui, p, track) {
            ui.image(image).size(size, size);
            return;
        }
        // At list size the generic app tile alone resembles an empty checkbox.
        ui.stack().w(size).h(size).children(|ui| {
            let ink = if let Some(Some(tile)) = self.placeholder.get() {
                ui.image(tile).size(size, size);
                Color::hex(0x526575)
            } else {
                ui.theme().muted_foreground
            };
            ui.canvas(size, size).pointer_events_none().paint(|p| {
                let inset = size * 0.125;
                p.icon(
                    IconName::Gear,
                    Rect::new(inset, inset, size - inset * 2., size - inset * 2.),
                    ink,
                );
            });
        });
    }
    pub fn close_inspector(&mut self) {
        self.inspector = None;
        self.large = None;
    }
    fn lookup(&mut self, ui: &mut Ui, p: &Process, track: bool) -> Option<&Bitmap> {
        let name = p.name.as_deref().ok()?;
        #[cfg(any(test, feature = "lifecycle-test"))]
        if let Some(icons) = &self.sample {
            return icons.get(name);
        }
        if let Some(entry) = self.entries.get(&p.key).filter(|entry| entry.name == name) {
            return entry.image.as_ref();
        }
        if track && p.key.reliable() {
            if self.inspector != Some(p.key)
                && let Some(delay) = self.gate.delay(p.key, Instant::now())
            {
                // Frequent live samples already run resolve(). Per-row timers
                // otherwise wake the whole table even for rows long gone.
                if !self.gate.use_sample_wake {
                    ui.request_repaint_after(delay);
                }
            } else {
                self.search.request(&mut self.wake_pending, ui);
            }
        }
        None
    }
}

pub const ROW: f32 = 26.;
// CPUI adds 12 pt inside either edge of the table, plus its 1 pt frame.
pub const LIST_INSET: f32 = 10.;
pub const CONTENT_INSET: f32 = LIST_INSET + 13.;

// Measure just the hovered row, after indentation, icons and counts have
// taken their space. A fully visible name needs no second copy on hover.
pub fn list_name(ui: &mut Ui, text: &str, hovered: bool, weight: FontWeight, muted: bool) {
    ui.row().w_fill().children(|ui| {
        let clipped = hovered && {
            let width = ui.available_width();
            let font = Font::ui(ui.theme().font_size).weight(weight);
            ui.font_system().measure(font, text) > width
        };
        ui.text(text)
            .font_weight(weight)
            .w_fill()
            .truncate()
            .when(muted, |t| t.muted())
            .when(clipped, |t| t.tooltip(text));
    });
}

pub fn disclosure(ui: &mut Ui, expanded: bool, labels: (&str, &str)) -> cpui::Response {
    let mut theme = ui.theme();
    theme.control_height_sm = 20.;
    // CPUI's icon_only requires a visible tooltip. Keep the same square
    // button, with the action named only for assistive technology.
    theme.spacing = 0.;
    theme.foreground = theme.muted_foreground;
    theme.radius = 4.;
    let (icon, label) = if expanded {
        (IconName::ChevronDown, labels.1)
    } else {
        (IconName::ChevronRight, labels.0)
    };
    ui.with_theme(theme, |ui| {
        ui.button("")
            .aria_label(label)
            .small()
            .ghost()
            .icon(icon)
            .w(theme.control_height_sm)
            .response()
    })
}
/// Paint behind the virtual table, using its actual scroll position. The
/// header and its separator stay fixed even when only part of a row is visible.
pub fn stripes(ui: &mut Ui, offset: f32) {
    let t = ui.theme();
    ui.canvas(cpui::Sizing::FILL, cpui::Sizing::FILL)
        .pointer_events_none()
        .paint(|p| {
            let (w, h) = p.size();
            let first = ROW + 2.;
            p.rect(
                Rect::new(0., 0., w, first),
                t.surface.mix(t.foreground, 0.045),
            );
            let rule = t.surface.mix(t.foreground, 0.12);
            p.rect(Rect::new(0., first - 1., w, 1.), rule);
            let stripe = t
                .surface
                .mix(t.foreground, if t.is_dark() { 0.047 } else { 0.034 });
            let mut y = first + ROW - offset.rem_euclid(2. * ROW);
            while y < h {
                let top = y.max(first);
                let x = LIST_INSET + 1.;
                p.rounded(
                    Rect::new(x, top, w - 2. * x, (y + ROW).min(h) - top),
                    5.,
                    stripe,
                );
                y += 2. * ROW;
            }
            p.rect(Rect::new(0., h - 1., w, 1.), rule);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::fixture;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn disclosure_is_silent_and_only_clipped_names_show_a_tooltip() {
        struct View {
            width: f32,
            arrow: Rect,
            expanded: bool,
        }
        impl cpui::App for View {
            fn ui(&mut self, ui: &mut Ui) {
                let columns = [cpui::TableColumn::new("名称")];
                ui.table(&columns, 1)
                    .h_fill()
                    .row_height(ROW)
                    .show(|row, _| {
                        let hovered = row.response().hovered();
                        row.cell(|ui| {
                            ui.row().w(self.width).items_center().gap(6).children(|ui| {
                                self.arrow = disclosure(ui, self.expanded, ("展开", "收起")).rect();
                                list_name(
                                    ui,
                                    "OrbStack Helper",
                                    hovered,
                                    FontWeight::NORMAL,
                                    false,
                                );
                            });
                        });
                    });
            }
        }
        let mut t = theme(false);
        t.tooltip = Color::hex(0xff00ff);
        let mut ctx = cpui::Context::new(t);
        let mut screen = cpui::Offscreen::new(400., 220., 1.).unwrap();
        let mut app = View {
            width: 240.,
            arrow: Rect::default(),
            expanded: false,
        };
        for _ in 0..2 {
            ctx.frame(&mut screen, &mut app);
        }
        let a = app.arrow;
        assert_eq!((a.w, a.h), (20., 20.));
        let mut now = Instant::now();
        let mut hover = |view: &mut View, dx, expected| {
            for i in 0..6 {
                now += Duration::from_millis(500);
                ctx.input.time = Some(now);
                ctx.input.pointer = Some((a.x + dx, a.y + 10.));
                ctx.frame(&mut screen, view);
                if i >= 4 {
                    let visible = screen
                        .snapshot()
                        .pixels
                        .iter()
                        .any(|p| p & 0xffffff == 0xff00ff);
                    assert_eq!(visible, expected, "x={dx}, width={}", view.width);
                }
            }
        };
        hover(&mut app, 10., false);
        app.expanded = true;
        hover(&mut app, 10., false);
        hover(&mut app, 47., false);
        app.width = 96.;
        hover(&mut app, 47., true);
        app.width = 240.;
        hover(&mut app, 47., false);
    }

    #[test]
    fn returning_bundles_reuse_pixels_but_not_misses_or_expired_images() {
        let image = Bitmap::from_rgba(32, 32, vec![255; 4096]).unwrap();
        let mut cache = BundleCache::default();
        let now = Instant::now();
        cache.current.insert(1, Some(image.clone()));
        cache.current.insert(2, None);
        cache.current.insert(3, Some(image.clone()));
        cache.retain(|id| id == 3, false, now);
        assert_eq!(cache.current.len(), 1);
        assert!(cache.current.contains_key(&3));
        cache.restore(2);
        assert!(!cache.current.contains_key(&2));
        cache.restore(1);
        assert_eq!(
            cache.current[&1].as_ref().unwrap().rgba().as_ptr(),
            image.rgba().as_ptr()
        );
        assert!(cache.recent.is_empty());
        cache.retain(|_| false, false, now);
        cache.retain(|_| false, false, now + BUNDLE_GRACE);
        cache.restore(1);
        assert!(cache.current.is_empty() && cache.recent.is_empty());
    }

    #[test]
    fn recent_bundles_are_bounded_even_when_sampling_is_paused() {
        let mut cache = BundleCache::default();
        let image = Bitmap::from_rgba(32, 32, vec![255; 4096]).unwrap();
        let now = Instant::now();
        for id in 0..100 {
            cache.current.insert(id, Some(image.clone()));
            cache.retain(|_| false, false, now);
        }
        assert_eq!(cache.recent.len(), RECENT_BUNDLES);
        cache.retain(|_| false, true, now);
        assert_eq!(cache.recent.len(), RECENT_BUNDLES / 4);
        cache.restore(0);
        cache.restore(99);
        assert!(!cache.current.contains_key(&0));
        assert!(cache.current.contains_key(&99));
    }

    #[test]
    fn only_new_search_input_restarts_the_row_delay() {
        let mut search = IconSearch::default();
        let start = Instant::now();
        let next = start + Duration::from_millis(60);
        search.observe("3", start);
        search.observe("3", next);
        assert_eq!(search.delay(start + SEARCH_SETTLE), None);
        search.observe("30", next);
        assert_eq!(search.delay(next), Some(SEARCH_SETTLE));
        search.observe("", next);
        assert_eq!(search.delay(next), None);
    }

    #[test]
    fn paused_search_shows_rows_before_icons_and_finishes_without_a_sample() {
        let mut app = fixture();
        app.paused = true;
        app.icons = Icons::default();
        app.query = "3002".into();
        let s = app.snapshot.clone().unwrap();
        let mut ctx = cpui::Context::new(theme(false));
        let mut screen = cpui::Offscreen::new(960., 640., 1.).unwrap();
        // Hold the deadline open even on a loaded test host.
        app.icons
            .search
            .observe(&app.query, Instant::now() + Duration::from_secs(10));
        assert!(ctx.frame(&mut screen, &mut app).wake.is_some());
        assert_eq!(app.icons.visible, [s.rows[1].key]);
        assert!(!app.icons.wake_pending);
        app.icons
            .resolve_with(&s, |_, _| panic!("early icon request"));
        app.icons.search.until = Some(Instant::now());
        ctx.frame(&mut screen, &mut app);
        assert!(app.icons.wake_pending);
        app.icons.resolve_with(&s, |_, _| Some(vec![255; 4096]));
        ctx.frame(&mut screen, &mut app);
        assert!(!app.icons.wake_pending);
        assert!(app.icons.entries[&s.rows[1].key].image.is_some());
    }

    #[test]
    fn fast_scroll_defers_icons_only_until_the_last_movement_settles() {
        let mut scroll = ScrollActivity::default();
        let start = Instant::now();
        let frame = Duration::from_millis(16);
        assert_eq!(scroll.observe(0., start), None);
        assert_eq!(scroll.observe(580., start + frame), None);
        assert_eq!(scroll.observe(621., start + frame * 2), Some(SCROLL_SETTLE));
        let last = start + frame * 3;
        assert_eq!(scroll.observe(662., last), Some(SCROLL_SETTLE));
        assert!(scroll.moving);
        assert_eq!(
            scroll.observe(662., last + frame),
            Some(SCROLL_SETTLE - frame)
        );
        assert_eq!(scroll.observe(662., last + SCROLL_SETTLE), None);
        assert!(!scroll.moving);
        assert_eq!(scroll.observe(0., last + SCROLL_SETTLE), None);
        assert_eq!(scroll.observe(1., last + SCROLL_SETTLE + frame), None);
    }

    #[test]
    fn missed_icons_retry_in_small_batches_without_repaint_loops() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let count = RETRIES_PER_SAMPLE * 3;
        let mut icons = Icons {
            visible: s.rows.iter().take(count).map(|p| p.key).collect(),
            ..Icons::default()
        };
        icons.resolve_with(s, |_, _| None);
        assert_eq!(icons.entries.len(), count);
        s.generation += RETRY_SAMPLES;
        let mut retried = std::collections::HashSet::new();
        for _ in 0..3 {
            let before = retried.len();
            icons.resolve_with(s, |key, _| {
                assert!(retried.insert(key));
                None
            });
            assert_eq!(retried.len() - before, RETRIES_PER_SAMPLE);
            icons.resolve_with(s, |_, _| panic!("redraw retried an icon"));
            assert_eq!(icons.entries.len(), count);
            s.generation += 1;
        }
        assert_eq!(retried.len(), count);
    }

    #[test]
    fn native_icon_gate_skips_transient_rows_and_recovers_after_stall() {
        let app = fixture();
        let s = app.snapshot.as_deref().unwrap();
        let a = s.rows[0].key;
        let b = s.rows[1].key;
        let now = Instant::now();
        let mut gate = IconGate {
            live: true,
            ..Default::default()
        };
        assert_eq!(gate.delay(a, now), Some(ROW_SETTLE));
        assert_eq!(gate.delay(a, now + ROW_SETTLE), None);
        gate.completed(now, now + NATIVE_STALL);
        assert!(gate.blocked(now + ROW_SETTLE));
        assert!(gate.delay(b, now + ROW_SETTLE).unwrap() > ROW_SETTLE);
        assert_eq!(gate.delay(b, now + NATIVE_STALL + ICON_COOLDOWN), None);
        let mut icons = Icons {
            visible: vec![a, b],
            gate,
            ..Default::default()
        };
        icons.resolve_with(s, |_, _| panic!("stalled native lookup retried"));
        icons.visible.clear();
        icons.resolve(s, true, Duration::from_millis(500));
        assert!(icons.gate.waiting.is_empty());
        icons.visible.push(b);
        icons.gate.live = false;
        icons.resolve_with(s, |key, _| {
            assert_eq!(key, b);
            None
        });
        assert!(icons.entries.contains_key(&b));
    }

    #[test]
    fn only_frequent_live_updates_replace_icon_timers() {
        let app = fixture();
        let s = app.snapshot.as_deref().unwrap();
        let mut icons = Icons::default();
        let fast = Duration::from_millis(500);
        icons.resolve(s, true, fast);
        assert!(!icons.gate.use_sample_wake); // cold viewport
        icons.visible.push(s.rows[0].key);
        icons.resolve_with(s, |_, _| None);
        icons.resolve(s, true, fast);
        assert!(icons.gate.use_sample_wake);
        icons.resolve(s, true, Duration::from_secs(5));
        assert!(!icons.gate.use_sample_wake);
        icons.resolve(s, false, fast);
        assert!(!icons.gate.use_sample_wake);
    }

    #[test]
    fn persistent_misses_back_off_but_late_registration_still_works() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let key = s.rows[0].key;
        let mut icons = Icons {
            visible: vec![key],
            ..Icons::default()
        };
        let mut calls = Vec::new();
        for tick in 0..=200 {
            s.generation = tick;
            icons.resolve_with(s, |_, side| {
                calls.push(tick);
                (tick >= 150).then(|| vec![255; (side * side * 4) as usize])
            });
        }
        assert_eq!(calls, [0, 10, 30, 70, 130, 190]);
        assert!(icons.entries[&key].image.is_some());
    }

    #[test]
    fn compact_icons_bound_batches_and_preserve_visible_and_negative_entries() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let mut icons = Icons {
            visible: s.rows.iter().take(8).map(|p| p.key).collect(),
            compact: true,
            ..Icons::default()
        };
        let [keep, miss, cold] = [icons.visible[0], icons.visible[1], icons.visible[2]];
        for count in [4, 8] {
            icons.resolve_with(s, |k, side| {
                (k != miss).then(|| vec![255; (side * side * 4) as usize])
            });
            assert_eq!(icons.entries.len(), count);
        }
        icons.visible = vec![keep];
        s.generation += 3;
        icons.resolve_with(s, |_, _| panic!("unnecessary reload"));
        assert!(icons.entries.contains_key(&cold));
        s.generation += 1;
        icons.resolve_with(s, |_, _| panic!("unnecessary reload"));
        assert_eq!(icons.entries.len(), 2);
        assert!(icons.entries[&keep].image.is_some());
        assert!(icons.entries[&miss].image.is_none());
    }

    #[test]
    fn opening_switching_and_closing_inspector_keeps_the_same_row_pixels() {
        let app = fixture();
        let s = app.snapshot.as_deref().unwrap();
        let a = s.rows[0].key;
        let b = s.rows[1].key;
        let mut icons = Icons {
            visible: vec![a, b],
            ..Icons::default()
        };
        icons.resolve_with(s, |k, side| {
            assert_eq!(side, 32);
            Some(vec![if k == a { 123 } else { 234 }; 32 * 32 * 4])
        });
        let original = icons.entries[&a].image.clone().unwrap();
        for target in [a, b] {
            icons.inspector = Some(target);
            icons.resolve_with(s, |k, side| {
                assert_eq!((k, side), (target, 96));
                Some(vec![255; 96 * 96 * 4])
            });
            let (key, entry) = icons.large.as_ref().unwrap();
            assert_eq!(*key, target);
            assert_eq!(entry.image.as_ref().unwrap().size(), (96, 96));
            assert_eq!(
                icons.entries[&a].image.as_ref().unwrap().rgba().as_ptr(),
                original.rgba().as_ptr()
            );
            icons.resolve_with(s, |_, _| panic!("reloaded a cached icon"));
        }
        icons.close_inspector();
        assert!(icons.large.is_none());
        icons.resolve_with(s, |_, _| panic!("closing reloaded a row"));
        assert_eq!(
            icons.entries[&a].image.as_ref().unwrap().rgba(),
            original.rgba()
        );
    }

    #[test]
    fn row_render_is_identical_while_inspector_uses_its_own_resolution() {
        struct View {
            icons: Icons,
            process: Process,
            detail: bool,
        }
        impl cpui::App for View {
            fn ui(&mut self, ui: &mut Ui) {
                if self.detail {
                    self.icons.inspector(ui, &self.process, true);
                } else {
                    self.icons.begin(ui, 0., "");
                    self.icons.row(ui, &self.process);
                }
            }
        }
        let app = fixture();
        let s = app.snapshot.as_deref().unwrap();
        let mut view = View {
            icons: Icons::default(),
            process: s.rows[0].clone(),
            detail: false,
        };
        // Deliberately different representations to catch accidental resampling.
        let load = |_: ProcessKey, side| {
            let color = if side == 32 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            Some(color.repeat((side * side) as usize))
        };
        for (dark, scale) in [(false, 1.), (false, 2.), (true, 2.), (true, 1.)] {
            let mut ctx = cpui::Context::new(theme(dark));
            let mut screen = cpui::Offscreen::new(64., 64., scale).unwrap();
            let mut render = |view: &mut View, detail| {
                view.detail = detail;
                ctx.frame(&mut screen, view);
                screen.snapshot().pixels.to_vec()
            };
            render(&mut view, false);
            assert!(view.icons.entries.is_empty());
            view.icons.resolve_with(s, load);
            let row = render(&mut view, false);
            let preview = render(&mut view, true);
            view.icons.resolve_with(s, load);
            let detail = render(&mut view, true);
            assert!(detail != preview);
            assert!(render(&mut view, false) == row);
            view.icons.close_inspector();
            view.icons
                .resolve_with(s, |_, _| panic!("unexpected reload"));
            assert!(render(&mut view, false) == row);
        }
    }

    #[test]
    fn inspector_miss_preserves_thumbnail_and_never_retargets_reused_pid() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let key = s.rows[0].key;
        let mut icons = Icons {
            visible: vec![key],
            ..Icons::default()
        };
        icons.resolve_with(s, |_, _| Some(vec![200; 32 * 32 * 4]));
        icons.inspector = Some(key);
        icons.resolve_with(s, |_, side| {
            assert_eq!(side, 96);
            None
        });
        assert!(icons.large.as_ref().unwrap().1.image.is_none());
        assert_eq!(icons.entries[&key].image.as_ref().unwrap().rgba()[0], 200);
        icons.resolve_with(s, |_, _| panic!("retry on redraw"));
        s.generation += RETRY_SAMPLES;
        icons.resolve_with(s, |_, side| {
            assert_eq!(side, 96);
            Some(vec![127; 96 * 96 * 4])
        });
        assert!(icons.large.as_ref().unwrap().1.image.is_some());
        s.rows[0].name = Ok("other".into());
        icons.visible.clear();
        icons.resolve_with(s, |_, side| {
            assert_eq!(side, 96);
            None
        });
        assert!(icons.large.as_ref().unwrap().1.image.is_none());
        let newer = ProcessKey {
            start: pulse_core::Start::Mach(88888),
            ..key
        };
        s.index.remove(&key);
        s.index.insert(newer, 0);
        s.rows[0].key = newer;
        icons.resolve_with(s, |_, _| panic!("looked up a reused PID"));
        assert!(icons.large.is_none());
    }

    #[test]
    fn identical_thumbnails_share_pixels_only_after_lookup() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let [a, b, c, d] = [s.rows[0].key, s.rows[1].key, s.rows[2].key, s.rows[3].key];
        let mut icons = Icons {
            visible: vec![a, b, c, d],
            ..Default::default()
        };
        let mut calls = Vec::new();
        icons.resolve_with(s, |key, side| {
            calls.push(key);
            if key == d {
                return None;
            }
            let mut pixels = vec![255; (side * side * 4) as usize];
            if key == c {
                *pixels.last_mut().unwrap() = 254;
            }
            Some(pixels)
        });
        assert_eq!(calls, [a, b, c, d]);
        let pixels = |key| icons.entries[&key].image.as_ref().unwrap().rgba().as_ptr();
        let shared = pixels(a);
        assert_eq!(shared, pixels(b));
        assert_ne!(shared, pixels(c));
        assert!(icons.entries[&d].image.is_none());
        s.generation += RETRY_SAMPLES;
        icons.resolve_with(s, |key, side| {
            assert_eq!(key, d);
            Some(vec![255; (side * side * 4) as usize])
        });
        assert_eq!(
            shared,
            icons.entries[&d].image.as_ref().unwrap().rgba().as_ptr()
        );
    }

    #[test]
    fn icons_follow_each_pid_not_its_name() {
        let mut app = fixture();
        let s = Arc::get_mut(app.snapshot.as_mut().unwrap()).unwrap();
        let [a, b, finder] = [s.rows[0].key, s.rows[1].key, s.rows[3].key];
        let mut icons = Icons {
            visible: vec![a, b, finder],
            inspector: Some(b),
            ..Icons::default()
        };
        let mut calls = Vec::new();
        icons.resolve_with(s, |key, side| {
            calls.push(key);
            if key == a {
                return None;
            }
            Some(vec![255; (side * side * 4) as usize])
        });
        assert_eq!(calls, [b, a, b, finder]);
        assert!(icons.entries[&a].image.is_none());
        assert!(icons.entries[&b].image.is_some());
        assert!(icons.entries[&finder].image.is_some());
        icons.resolve_with(s, |_, _| panic!("cache miss on unchanged sample"));
        s.generation += RETRY_SAMPLES;
        icons.resolve_with(s, |key, side| {
            assert_eq!(key, a);
            Some(vec![255; (side * side * 4) as usize])
        });
        assert!(icons.entries[&a].image.is_some());
        s.rows[3].name = Ok("rustc".into());
        icons.resolve_with(s, |key, _| {
            assert_eq!(key, finder);
            None
        });
        assert!(icons.entries[&finder].image.is_none());
        let newer = pulse_core::ProcessKey {
            start: pulse_core::Start::Mach(98765),
            ..finder
        };
        s.index.remove(&finder);
        s.index.insert(newer, 3);
        s.rows[3].key = newer;
        icons.visible = vec![newer];
        icons.resolve_with(s, |key, _| {
            calls.push(key);
            None
        });
        assert!(!icons.entries.contains_key(&finder));
        assert_eq!(calls, [b, a, b, finder, newer]);
    }

    #[test]
    fn paused_scroll_loads_new_rows_then_stops_waking() {
        let mut app = fixture();
        app.icons = Icons::default();
        app.paused = true;
        let s = app.snapshot.clone().unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        let mut ctx = cpui::Context::new(theme(false));
        ctx.set_waker(cpui::Waker::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let mut screen = cpui::Offscreen::new(1120., 760., 1.).unwrap();
        let mut load_rows = |app: &mut crate::Pulse, scroll| {
            ctx.input.pointer = Some((128., 180.));
            ctx.input.scroll = scroll;
            let mut calls = 0;
            for _ in 0..6 {
                ctx.frame(&mut screen, app);
                if !app.icons.wake_pending {
                    return calls;
                }
                let before = calls;
                app.icons.resolve_with(&s, |_, _| {
                    calls += 1;
                    None
                });
                assert!((1..=12).contains(&(calls - before)));
            }
            panic!("unbounded wake loop");
        };
        assert!(load_rows(&mut app, 0.) > 12);
        let initial = wakes.load(Ordering::Relaxed);
        assert!(initial > 0);
        assert!(load_rows(&mut app, 580.) > 0);
        assert!(wakes.load(Ordering::Relaxed) > initial);
        assert_eq!(load_rows(&mut app, 0.), 0);
    }
}
