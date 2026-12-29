use cpui::{Bitmap, Color, IconName, Rect, Theme, Ui};
use pulse_core::{Process, ProcessKey, Snapshot};
use pulse_macos::diagnostics::BundleIcon;
use pulse_macos::{ICON_SIZE, THUMBNAIL_SIZE};
use std::{
    cell::OnceCell,
    collections::HashMap,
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
const ROW_ICON: f32 = 16.;
const RETRY_SAMPLES: u64 = 10;
const RETRIES_PER_SAMPLE: usize = 3;
const SCROLL_SETTLE: Duration = Duration::from_millis(85);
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
    name: String,
    image: Option<Bitmap>,
    generation: u64,
}
#[derive(Default)]
pub struct Icons {
    placeholder: OnceCell<Option<Bitmap>>,
    entries: HashMap<ProcessKey, IconEntry>,
    visible: Vec<ProcessKey>,
    bundles: HashMap<u64, Option<Bitmap>>,
    visible_bundles: Vec<(u64, BundleIcon)>,
    scroll: ScrollActivity,
    retry_generation: Option<u64>,
    inspector: Option<ProcessKey>,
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
    pub fn resolve(&mut self, s: &Snapshot) {
        self.resolve_with(s, pulse_macos::application_icon);
    }
    fn resolve_with(
        &mut self,
        s: &Snapshot,
        mut load: impl FnMut(ProcessKey, u32) -> Option<Vec<u8>>,
    ) {
        self.wake_pending = false;
        // A 16 pt row only needs a 32 px Retina thumbnail. Reserve the
        // 96 px image for the current inspector, not every visited process.
        let size = |key| {
            if self.inspector == Some(key) {
                ICON_SIZE
            } else {
                THUMBNAIL_SIZE
            }
        };
        self.entries.retain(|k, entry| {
            s.get(*k)
                .is_some_and(|p| p.name.as_ref() == Ok(&entry.name))
                && entry.image.as_ref().is_none_or(|b| b.size().0 == size(*k))
        });
        if self.entries.len() > 160 {
            self.entries
                .retain(|k, _| self.inspector == Some(*k) || self.visible.contains(k));
        }
        // Late AppKit registrations are common, but expiring all misses at
        // once makes the entire viewport wake and reload every tenth tick.
        // Keep old placeholders valid until their turn, oldest first.
        if self.retry_generation != Some(s.generation) {
            self.retry_generation = Some(s.generation);
            let mut due = Vec::new();
            for k in self.inspector.iter().chain(&self.visible) {
                if let Some(entry) = self.entries.get(k)
                    && entry.image.is_none()
                    && s.generation.saturating_sub(entry.generation) >= RETRY_SAMPLES
                {
                    due.push((entry.generation, *k));
                }
            }
            due.sort_unstable_by_key(|&(generation, _)| generation);
            for (_, key) in due.into_iter().take(RETRIES_PER_SAMPLE) {
                self.entries.remove(&key);
            }
        }
        // Keep application thumbnails separate: a helper's detail row and
        // inspector must never inherit the icon of its enclosing bundle.
        if !self.scroll.moving {
            self.bundles
                .retain(|id, _| self.visible_bundles.iter().any(|(k, _)| k == id));
        }
        let mut pending = 0;
        for (id, icon) in &self.visible_bundles {
            if pending == 12 {
                break;
            }
            self.bundles.entry(*id).or_insert_with(|| {
                pending += 1;
                Bitmap::from_rgba(THUMBNAIL_SIZE, THUMBNAIL_SIZE, icon.thumbnail()?)
            });
        }
        for k in self.inspector.iter().chain(&self.visible) {
            if self.entries.len() >= ICON_LIMIT || pending == 12 {
                break;
            }
            if !k.reliable() || self.entries.contains_key(k) {
                continue;
            }
            let Some(name) = s.get(*k).and_then(|p| p.name.as_ref().ok()) else {
                continue;
            };
            let side = size(*k);
            let image = load(*k, side).and_then(|rgba| Bitmap::from_rgba(side, side, rgba));
            self.entries.insert(
                *k,
                IconEntry {
                    name: name.clone(),
                    image,
                    generation: s.generation,
                },
            );
            pending += 1;
        }
    }
    pub fn begin(&mut self, ui: &mut Ui, offset: f32) {
        let appearance = (ui.theme().is_dark(), ui.scale_factor());
        if self.appearance != Some(appearance) {
            self.entries.clear();
            self.bundles.clear();
            self.appearance = Some(appearance);
        }
        self.visible.clear();
        self.visible_bundles.clear();
        if let Some(delay) = self.scroll.observe(offset, Instant::now()) {
            // Revisit the final viewport even when the sampler is paused.
            ui.request_repaint_after(delay);
        }
    }
    pub fn app_row(&mut self, ui: &mut Ui, p: &Process, bundle: Option<(u64, &BundleIcon)>) {
        if let Some((id, icon)) = bundle {
            let track = !self.scroll.moving && self.visible_bundles.len() < ICON_LIMIT;
            if track {
                self.visible_bundles.push((id, icon.clone()));
            }
            match self.bundles.get(&id) {
                Some(Some(bitmap)) => {
                    ui.image(bitmap).size(ROW_ICON, ROW_ICON);
                    return;
                }
                None => {
                    if track {
                        Self::request_resolution(&mut self.wake_pending, ui);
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
        // Reserve one entry for the inspector, even if its row is offscreen.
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
            Self::request_resolution(&mut self.wake_pending, ui);
        }
        self.draw(ui, p, live, 46.);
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
    }
    fn lookup(&mut self, ui: &Ui, p: &Process, track: bool) -> Option<&Bitmap> {
        let name = p.name.as_deref().ok()?;
        #[cfg(any(test, feature = "lifecycle-test"))]
        if let Some(icons) = &self.sample {
            return icons.get(name);
        }
        if let Some(entry) = self.entries.get(&p.key).filter(|entry| entry.name == name) {
            return entry.image.as_ref();
        }
        if track && p.key.reliable() {
            // A scroll or filter can expose new rows even while sampling is paused.
            Self::request_resolution(&mut self.wake_pending, ui);
        }
        None
    }
}

pub const ROW: f32 = 26.;
// CPUI adds 12 pt inside either edge of the table, plus its 1 pt frame.
pub const LIST_INSET: f32 = 10.;
pub const CONTENT_INSET: f32 = LIST_INSET + 13.;

pub fn disclosure(ui: &mut Ui, expanded: bool, labels: (&str, &str)) -> cpui::Response {
    let mut theme = ui.theme();
    theme.control_height_sm = 20.;
    theme.foreground = theme.muted_foreground;
    theme.radius = 4.;
    let (icon, label) = if expanded {
        (IconName::ChevronDown, labels.1)
    } else {
        (IconName::ChevronRight, labels.0)
    };
    ui.with_theme(theme, |ui| {
        ui.button(label)
            .small()
            .ghost()
            .icon(icon)
            .icon_only()
            .tooltip(label)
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
    fn only_the_inspected_process_keeps_a_large_bitmap() {
        let app = fixture();
        let s = app.snapshot.as_deref().unwrap();
        let a = s.rows[0].key;
        let b = s.rows[1].key;
        let mut icons = Icons {
            visible: vec![a, b],
            ..Icons::default()
        };
        for target in [None, Some(a), Some(b), None] {
            icons.inspector = target;
            icons.resolve_with(s, |_, side| Some(vec![255; (side * side * 4) as usize]));
            for k in [a, b] {
                let side = if target == Some(k) { 96 } else { 32 };
                assert_eq!(
                    icons.entries[&k].image.as_ref().unwrap().size(),
                    (side, side)
                );
            }
        }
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
        assert_eq!(calls, [b, a, finder]);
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
        assert_eq!(calls, [b, a, finder, newer]);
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
