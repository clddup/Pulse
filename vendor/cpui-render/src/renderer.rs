//! The renderer and frame drawing.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use winit::window::Window;

use crate::cache::StrokeCache;
use crate::draw::canvas::{Canvas, IRect, Scratch, Wall};
use crate::draw::frame::Pending;
use crate::geometry::{PIXEL_LIMIT, pixel, pixel_round};
use crate::parallel;
use crate::present::{self, Presenter};
use crate::region::Region;
use crate::text::Metrics;
use crate::text::font::Fonts;
use crate::text::glyphs::GlyphCache;
use crate::text::line::{Direction, TextCluster};
use crate::wallpaper::{Map, Wallpaper};
use crate::{
    Color, Covered, DesktopTextSettings, Error, Font, FontSet, Frame, PixelRect, Rect,
    TextAntialias,
};

/// Holds the fonts, glyph cache and presentation target, and draws whole frames.
pub struct Renderer {
    pub(crate) target: Target,
    /// The fonts and glyph cache, which the other windows of the thread may share.
    pub(crate) fonts: FontSystem,
    pub(crate) strokes: StrokeCache,
    scratch: Scratch,
    /// See [`Self::set_transparent`].
    transparent: bool,
    /// Coverage tables: `[0]` for dark ink (light surfaces), `[1]` for light ink (dark surfaces).
    pub(crate) gamma: [[u8; 256]; 2],
    /// Last contrast applied to `gamma`; synced from `fonts` each frame.
    contrast: Option<u16>,
    /// See [`Self::set_text_antialias`].
    text_antialias: TextAntialias,
    /// The system scale factor times [`Self::zoom`]; see [`Self::resize`] and [`Self::set_zoom`].
    pub(crate) scale: f32,
    /// The system scale factor: kept, since dividing the zoom back out of `scale` drifts.
    display: f32,
    zoom: f32,
    /// `0xAARRGGBB`.
    pub(crate) background: u32,
    /// See [`Self::cover_next_frame`].
    pub(crate) cover: Option<Rect>,
    /// Physical pixels; see [`Self::base_next_frame`].
    pub(crate) base: Vec<(IRect, u32)>,
    pending: Pending,
    /// 0 chooses automatically.
    threads: usize,
    /// Declared damage in physical pixels; `None` means the whole frame.
    damage: Option<Region>,
    /// Pixels declared to move next frame; see [`Self::scroll_next_frame`].
    moved: Option<Move>,
    /// Recent partial frames, newest first. A full frame invalidates all older changes.
    history: VecDeque<Change>,
    /// See [`Self::changed_rects`].
    changed: Region,
    /// The next frame must be redrawn whole.
    stale: bool,
    /// See [`Self::set_wallpaper`]; windows may share one.
    wallpaper: Option<Arc<Wallpaper>>,
    /// Image columns and rows of the canvas, and the image area and scale they were made for.
    wall_map: Map,
    wall_span: (IRect, f32),
    /// Buffers reused every frame: base rectangles as image tints, one row, and rows saved while
    /// moving pixels in parallel, released when idle.
    wall_rects: Vec<(IRect, u32)>,
    row: Vec<u32>,
    seam: Vec<u32>,
}

/// The loaded fonts and their glyph cache, which measure text and which renderers draw with.
///
/// It exists apart from any window, so text can be measured before one is created, as when a
/// window's size is counted in character cells. Renderers given the same one
/// ([`Renderer::with_font_system`]) share a single copy of the fonts and the rasterized glyphs.
/// A clone is another handle to the same fonts. It stays on the thread that created it.
///
/// # Examples
///
/// ```
/// use cpui_render::{Color, Font, FontSet, FontSystem, Renderer};
///
/// # fn main() -> Result<(), cpui_render::Error> {
/// let fonts = FontSystem::new(&FontSet::default())?;
/// // A window for 80 columns and 24 rows of 13 pixel text.
/// let cell = fonts.metrics(Font::mono(13.0));
/// let size = (80.0 * cell.cell, 24.0 * (cell.ascent + cell.descent));
///
/// let mut renderer = Renderer::offscreen(size.0, size.1, 1.0, Color::hex(0xffffff))?;
/// renderer.set_font_system(fonts.clone());
/// assert_eq!(renderer.font_system().metrics(Font::mono(13.0)).cell, cell.cell);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct FontSystem(pub(crate) Rc<RefCell<GlyphCache>>);

/// Fonts loaded on any thread ahead of a [`FontSystem`].
///
/// [`FontPreload::new`] discovers and opens the fonts, which can be slow; call it on a background
/// thread during startup, then hand the result to [`FontSystem::from_preload`] on the thread that
/// draws. It is [`Send`] and holds no glyph cache, so moving it to another thread is cheap.
///
/// # Examples
///
/// ```
/// use cpui_render::{Font, FontPreload, FontSet, FontSystem};
///
/// # fn main() -> Result<(), cpui_render::Error> {
/// let set = FontSet::default();
/// let preload = std::thread::spawn(move || FontPreload::new(&set))
///     .join()
///     .expect("the preload thread panicked")?;
/// let fonts = FontSystem::from_preload(preload);
/// assert!(fonts.metrics(Font::ui(14.0)).cell > 0.0);
/// # Ok(())
/// # }
/// ```
pub struct FontPreload {
    fonts: Fonts,
}

impl FontPreload {
    /// Loads the fonts and weights in `fonts`; [`FontSet::default`] uses the platform's.
    ///
    /// This is what [`FontSystem::new`] does before creating its glyph cache. It may be called on
    /// any thread.
    ///
    /// # Errors
    ///
    /// When no usable font is found. Configured fonts that are missing are skipped, not an
    /// error.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{FontPreload, FontSet, FontSpec};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut set = FontSet::default();
    /// set.mono = vec![FontSpec::Name("Menlo".into())];
    /// let preload = FontPreload::new(&set)?;
    /// # let _ = preload;
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(fonts: &FontSet) -> Result<FontPreload, Error> {
        Ok(FontPreload {
            fonts: Fonts::load(fonts)?,
        })
    }
}

impl FontSystem {
    /// Loads the fonts and weights in `fonts`; [`FontSet::default`] uses the platform's.
    ///
    /// # Errors
    ///
    /// When no usable font is found. Configured fonts that are missing are skipped, not an
    /// error.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{FontSet, FontSpec, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut set = FontSet::default();
    /// set.mono = vec![FontSpec::Name("Menlo".into())];
    /// let fonts = FontSystem::new(&set)?;
    /// # let _ = fonts;
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(fonts: &FontSet) -> Result<FontSystem, Error> {
        Ok(FontSystem::from_preload(FontPreload::new(fonts)?))
    }

    /// Creates a font system from fonts loaded ahead by [`FontPreload`].
    ///
    /// Unlike [`Self::new`], this does no font discovery or file loading, so it is cheap to call
    /// on the drawing thread after loading the fonts in the background.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{FontPreload, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let preload = FontPreload::new(&FontSet::default())?;
    /// let fonts = FontSystem::from_preload(preload);
    /// # let _ = fonts;
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_preload(preload: FontPreload) -> FontSystem {
        let glyphs = GlyphCache::new(preload.fonts);
        FontSystem(Rc::new(RefCell::new(glyphs)))
    }

    /// Returns the metrics of `font`, in logical pixels.
    ///
    /// A monospaced cell width is the advance of `0`. Italic text has the same metrics.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let metrics = fonts.metrics(Font::ui(14.0));
    /// assert!(metrics.ascent + metrics.descent > 14.0 * 0.8);
    /// # Ok(())
    /// # }
    /// ```
    pub fn metrics(&self, font: Font) -> Metrics {
        self.0.borrow().metrics(font.kind, font.size)
    }

    /// Returns a number that changes whenever the fonts change, through
    /// [`Renderer::set_fonts`]. Font systems not shared never have the same one. A cache of
    /// measurements is valid while it stays the same.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, FontSet, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// let before = renderer.font_system().revision();
    /// renderer.set_fonts(&FontSet::default())?;
    /// assert_ne!(renderer.font_system().revision(), before);
    /// # Ok(())
    /// # }
    /// ```
    pub fn revision(&self) -> u64 {
        self.0.borrow().revision
    }

    /// Sets the desktop's text settings, which text following the system takes as defaults.
    /// Returns whether they changed; renderers drawing with these fonts then need
    /// [`Renderer::invalidate`]. See [`DesktopTextSettings`] for an example.
    pub fn set_desktop_settings(&self, settings: DesktopTextSettings) -> bool {
        self.0.borrow_mut().set_desktop(settings)
    }

    /// Sets the text contrast override (`1000..=2200`, matching Windows `ClearType`, default
    /// `1400`; `None` restores the renderer default). Returns whether it changed.
    ///
    /// Renderers sharing these fonts pick up the updated coverage table on their next frame.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// assert!(renderer.font_system().set_text_contrast(Some(1600)));
    /// assert!(!renderer.font_system().set_text_contrast(Some(1600)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_text_contrast(&self, contrast: Option<u16>) -> bool {
        self.0.borrow_mut().set_contrast(contrast)
    }

    /// Returns the width of `text` in logical pixels, the same as [`Frame::measure`].
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::ui(14.0);
    /// assert!(fonts.measure(font, "wider") > fonts.measure(font, "wide"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn measure(&self, font: Font, text: &str) -> f32 {
        let (kind, style, size) = font.parts();
        self.0.borrow_mut().measure(kind, style, size, text)
    }

    /// Measures one line of a paragraph of direction `dir`, as [`Frame::text_line`] draws it.
    ///
    /// # Examples
    ///
    /// ```
    /// # use cpui_render::{Direction, Font, FontSet, FontSystem};
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let width = fonts.measure_line(Font::ui(14.0), "שלום 123", Direction::Rtl);
    /// assert!(width > 0.0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn measure_line(&self, font: Font, text: &str, dir: Direction) -> f32 {
        self.0.borrow_mut().measure_line(font.parts(), text, dir)
    }

    /// Returns the width of the byte `range` of `text` in logical pixels, measured as part of all
    /// of `text`, as [`Frame::measure_in`] does.
    ///
    /// # Panics
    ///
    /// Panics if `range` is out of bounds, reversed, or splits a character.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let text = "中文——text";
    /// let width = fonts.measure_in(Font::ui(14.0), text, "中文".len()..text.len());
    /// assert!(width > 0.0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn measure_in(&self, font: Font, text: &str, range: std::ops::Range<usize>) -> f32 {
        self.0.borrow_mut().measure_in(font.parts(), text, range)
    }

    /// Passes the clusters of `text`, shaped as one line of a paragraph with direction `dir`,
    /// to `each`, from left to right; see [`TextCluster`].
    ///
    /// A grid of cells gives each cluster the cells its width needs, and draws it with
    /// [`Frame::cell_text`].
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::mono(14.0);
    /// let cell = fonts.metrics(font).cell;
    /// let mut columns = 0;
    /// fonts.clusters(font, "ab", Direction::Ltr, |cluster| {
    ///     columns += (cluster.width / cell).round().max(1.0) as usize;
    /// });
    /// assert_eq!(columns, 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn clusters(&self, font: Font, text: &str, dir: Direction, each: impl FnMut(TextCluster)) {
        self.0.borrow_mut().clusters(font.parts(), text, dir, each);
    }

    /// Returns the caret x before byte `index`, as [`Frame::caret_x`] does, for layout before
    /// drawing.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::ui(14.0);
    /// let end = fonts.caret_x(font, "abc", Direction::Ltr, 3);
    /// assert!((end - fonts.measure(font, "abc")).abs() < 0.5);
    /// # Ok(())
    /// # }
    /// ```
    pub fn caret_x(&self, font: Font, text: &str, dir: Direction, index: usize) -> f32 {
        let (kind, style, size) = font.parts();
        self.0.borrow_mut().caret_x(kind, style, size, text, dir, index)
    }

    /// Measures the row `range` of the paragraph `text` in direction `dir`, as
    /// [`Frame::measure_row`] does, for layout before drawing.
    ///
    /// # Panics
    ///
    /// Panics if the range is out of bounds, reversed, or splits a character.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let width = fonts.measure_row(Font::ui(14.0), "abc (def)", 4..9, Direction::Ltr);
    /// assert!(width > 0.0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn measure_row(
        &self,
        font: Font,
        text: &str,
        range: std::ops::Range<usize>,
        dir: Direction,
    ) -> f32 {
        let (kind, style, size) = font.parts();
        let row = self.0.borrow_mut().line_row((kind, style, size), text, range.clone(), dir);
        match row {
            Some(line) => line.width,
            None => self.measure_line(font, &text[range], dir),
        }
    }

    /// Returns the caret x before byte `index` of the paragraph `text`, from the left edge of its
    /// row `range`, as [`Frame::text_row`] draws it and [`Self::caret_x`] places a whole line's.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::ui(14.0);
    /// let x = fonts.caret_x_row(font, "abc (def)", 4..9, Direction::Ltr, 4);
    /// assert_eq!(x, 0.0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn caret_x_row(
        &self,
        font: Font,
        text: &str,
        range: std::ops::Range<usize>,
        dir: Direction,
        index: usize,
    ) -> f32 {
        let index = index.clamp(range.start, range.end);
        let start = range.start;
        let (kind, style, size) = font.parts();
        let row = self.0.borrow_mut().line_row((kind, style, size), text, range.clone(), dir);
        match row {
            Some(line) => line.caret_x(&text[range], index - start),
            None => {
                self.0.borrow_mut().caret_x(kind, style, size, &text[range], dir, index - start)
            }
        }
    }

    /// Returns the byte of `text` whose caret is nearest `x` from the left edge of its row
    /// `range`, cut to the row, as [`Self::index_at`] does for a whole line.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::ui(14.0);
    /// let text = "abc (def)";
    /// assert_eq!(fonts.index_at_row(font, text, 4..9, Direction::Ltr, -5.0), 4);
    /// assert_eq!(fonts.index_at_row(font, text, 4..9, Direction::Ltr, 500.0), 9);
    /// # Ok(())
    /// # }
    /// ```
    pub fn index_at_row(
        &self,
        font: Font,
        text: &str,
        range: std::ops::Range<usize>,
        dir: Direction,
        x: f32,
    ) -> usize {
        let start = range.start;
        let (kind, style, size) = font.parts();
        let row = self.0.borrow_mut().line_row((kind, style, size), text, range.clone(), dir);
        match row {
            Some(line) => start + line.index_at(&text[range], x),
            None => start + self.0.borrow_mut().index_at(kind, style, size, &text[range], dir, x),
        }
    }

    /// Returns the byte index whose caret is nearest `x`, as [`Frame::index_at`] does, for hit
    /// testing before drawing.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let font = Font::ui(14.0);
    /// assert_eq!(fonts.index_at(font, "abc", Direction::Ltr, 0.0), 0);
    /// assert_eq!(fonts.index_at(font, "abc", Direction::Ltr, 1000.0), 3);
    /// # Ok(())
    /// # }
    /// ```
    pub fn index_at(&self, font: Font, text: &str, dir: Direction, x: f32) -> usize {
        let (kind, style, size) = font.parts();
        self.0.borrow_mut().index_at(kind, style, size, text, dir, x)
    }

    /// Passes the left and right edge of each stretch of the selected bytes `range` to `span`,
    /// as [`Frame::selection_spans`] does, for layout before drawing.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Direction, Font, FontSet, FontSystem};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let fonts = FontSystem::new(&FontSet::default())?;
    /// let mut width = 0.0;
    /// fonts.selection_spans(Font::ui(14.0), "abc", Direction::Ltr, 0..2, |left, right| {
    ///     width += right - left;
    /// });
    /// assert!(width > 0.0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn selection_spans(
        &self,
        font: Font,
        text: &str,
        dir: Direction,
        range: std::ops::Range<usize>,
        span: impl FnMut(f32, f32),
    ) {
        let (kind, style, size) = font.parts();
        self.0.borrow_mut().spans(kind, style, size, text, dir, range, span);
    }
}

/// At least the number of presentation buffers.
const HISTORY: usize = 4;

/// The pixels of a rectangle moved by `(dx, dy)`, in physical pixels.
type Move = (IRect, (i32, i32));

/// What a drawn frame changed: the pixels it moved, then the areas it redrew.
struct Change {
    damage: Region,
    moved: Option<Move>,
}

/// Plans how to bring a buffer `age` frames old up to a frame that moves `moved` and redraws
/// `damage`: the areas to redraw, and the pixels to move first. `None` redraws everything.
///
/// When every frame that moves pixels moves the same rectangle, their moves add up to one, and
/// what an earlier frame redrew inside it moves along with the later frames. Otherwise, and with
/// a wallpaper, which stays in place behind the content, the moved rectangles are redrawn.
fn plan(
    damage: &Region,
    moved: Option<Move>,
    age: Option<u32>,
    wall: bool,
    history: &VecDeque<Change>,
) -> Option<(Region, Option<Move>)> {
    if age == Some(1) && moved.is_none() {
        return Some((*damage, None));
    }
    let missed = age?.checked_sub(1)? as usize;
    if missed > history.len() {
        return None;
    }
    let changes = || history.iter().take(missed);
    let mut region = *damage;
    let mut moves = moved
        .iter()
        .chain(changes().filter_map(|c| c.moved.as_ref()))
        .map(|&(rect, _)| rect);
    let first = moves.next();
    let shared = first.filter(|&rect| !wall && moves.clone().all(|other| other == rect));
    let Some(rect) = shared else {
        first.into_iter().chain(moves).for_each(|rect| region.add(rect));
        changes().for_each(|c| region.merge(&c.damage));
        return Some((region, None));
    };
    let mut by = moved.map_or((0, 0), |(_, by)| by);
    for change in changes() {
        for &area in change.damage.iter() {
            let inside = area.intersect(rect);
            if inside != area {
                region.add(area);
            }
            region.add(inside.translate(by).intersect(rect));
        }
        if let Some((_, (dx, dy))) = change.moved {
            by = (by.0 + dx, by.1 + dy);
        }
    }
    if by.0.unsigned_abs() >= rect.width() as u32 || by.1.unsigned_abs() >= rect.height() as u32 {
        region.add(rect);
        return Some((region, None));
    }
    Some((region, (by != (0, 0)).then_some((rect, by))))
}

/// Damage reaching this many tenths of the window redraws it whole.
const PARTIAL_LIMIT: i64 = 6;

/// Smallest redrawn area, in physical pixels, that uses helper threads.
const PARALLEL_PIXELS: usize = 1 << 21;

/// Threads to draw `pixels` with: `threads` if set, else helpers for a large enough area.
fn thread_count(threads: usize, pixels: usize) -> usize {
    match threads {
        0 if pixels >= PARALLEL_PIXELS => parallel::threads(),
        0 => 1,
        n => n,
    }
}

pub(crate) enum Target {
    /// Boxed: a presenter holds a platform connection, far more than an offscreen target, and
    /// one renderer has exactly one.
    Window(Arc<Window>, Box<Presenter>),
    Image(Images),
}

/// Offscreen images, used in turn.
pub(crate) struct Images {
    images: Vec<Snapshot>,
    last: usize,
    /// Frame serial last drawn into each image; 0 means never.
    pub(crate) drawn: Vec<u64>,
    pub(crate) serial: u64,
}

fn valid_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Only logical inputs go through the truncating conversion.
fn image_pixels(width: f32, height: f32, scale: f32) -> (u32, u32) {
    ((width * scale) as u32, (height * scale) as u32)
}

fn image_size(w: u32, h: u32) -> (u32, u32) {
    // Both edges must be drawable and a buffer must fit in the address space.
    let fits = w.checked_mul(h).is_some_and(|n| n as usize <= isize::MAX as usize / 4);
    if w.max(h) > PIXEL_LIMIT as u32 || !fits {
        return (0, 0);
    }
    (w, h)
}

/// A frame rendered offscreen; each pixel is `0xAARRGGBB`.
///
/// # Examples
///
/// ```
/// use cpui_render::{Color, Rect, Renderer};
///
/// let Ok(mut renderer) = Renderer::offscreen(4.0, 2.0, 1.0, Color::hex(0xffffff)) else {
///     return;
/// };
/// renderer.draw(|frame| frame.rect(Rect::new(0.0, 0.0, 2.0, 2.0), Color::hex(0xff0000)));
/// let snapshot = renderer.snapshot().unwrap();
/// assert_eq!((snapshot.width, snapshot.height), (4, 2));
/// assert_eq!(snapshot.pixels[0] & 0x00ff_ffff, 0xff0000);
/// assert_eq!(snapshot.pixels[3] & 0x00ff_ffff, 0xffffff);
/// ```
pub struct Snapshot {
    /// The pixel data in row-major order.
    pub pixels: Vec<u32>,
    /// The width in physical pixels.
    pub width: u32,
    /// The height in physical pixels.
    pub height: u32,
}

impl Snapshot {
    fn blank(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        let len = width as usize * height as usize;
        // Reuse storage during a drag, but release a much larger canvas.
        if len <= self.pixels.capacity() / 4 {
            *self = Self::blank(width, height);
        } else {
            self.width = width;
            self.height = height;
            self.pixels.clear();
            self.pixels.resize(len, 0);
        }
    }
}

/// Coverage tables for dark ink (`[0]`, light surfaces) and light ink (`[1]`, dark surfaces).
///
/// An optional `ClearType` `contrast` (`1000..=2200`, Windows default `1400`) scales the base
/// exponents proportionally so system contrast tuning takes effect while stock Windows matches
/// `[1.1, 1.25]`.
fn gammas_for(contrast: Option<u16>) -> [[u8; 256]; 2] {
    let table = |base: f32| {
        let exponent = match contrast {
            Some(value) => (base * (value.clamp(1000, 2200) as f32 / 1400.0)).clamp(0.85, 2.2),
            None => base,
        };
        std::array::from_fn(|i| {
            let coverage = i as f32 / 255.0;
            ((1.0 - (1.0 - coverage).powf(exponent)) * 255.0 + 0.5) as u8
        })
    };
    [table(1.1), table(1.25)]
}

impl Renderer {
    /// Creates a renderer presenting to `window`, with the fonts and weights in `fonts`;
    /// [`FontSet::default`] uses the platform's.
    ///
    /// # Errors
    ///
    /// When no usable font is found or the platform's presentation buffer cannot be created.
    /// Configured fonts that are missing are skipped, not an error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn create(window: std::sync::Arc<winit::window::Window>) -> Result<(), cpui_render::Error> {
    /// use cpui_render::{Color, FontSet, FontSpec, FontWeight, FontWeights, Renderer};
    ///
    /// let mut fonts = FontSet::default();
    /// fonts.mono = vec![FontSpec::Name("Menlo".into())];
    /// fonts.weights = FontWeights::uniform(FontWeight(450));
    /// let renderer = Renderer::new(window, Color::hex(0xffffff), &fonts)?;
    /// # let _ = renderer;
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(window: Arc<Window>, background: Color, fonts: &FontSet) -> Result<Renderer, Error> {
        Self::with_font_system(window, background, FontSystem::new(fonts)?)
    }

    /// Like [`Self::new`], with fonts loaded ahead by [`FontPreload`].
    ///
    /// # Errors
    ///
    /// When the platform's presentation buffer cannot be created.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn create(
    /// #     window: std::sync::Arc<winit::window::Window>,
    /// #     preload: cpui_render::FontPreload,
    /// # ) -> Result<(), cpui_render::Error> {
    /// use cpui_render::{Color, Renderer};
    ///
    /// let renderer = Renderer::with_preload(window, Color::hex(0xffffff), preload)?;
    /// # let _ = renderer;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_preload(
        window: Arc<Window>,
        background: Color,
        fonts: FontPreload,
    ) -> Result<Renderer, Error> {
        Self::with_font_system(window, background, FontSystem::from_preload(fonts))
    }

    /// Replaces the fonts with `fonts`, dropping cached glyphs, advances, metrics and lines, and
    /// redraws the whole next frame.
    ///
    /// Renderers sharing the fonts ([`Self::font_system`]) change with it; call
    /// [`Self::invalidate`] on them.
    ///
    /// # Errors
    ///
    /// When no usable font is found; the fonts are then kept.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, FontSet, FontWeight, FontWeights, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// let mut fonts = FontSet::default();
    /// fonts.weights = FontWeights::uniform(FontWeight(600));
    /// renderer.set_fonts(&fonts)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_fonts(&mut self, fonts: &FontSet) -> Result<(), Error> {
        let fonts = Fonts::load(fonts)?;
        self.fonts.0.borrow_mut().set_fonts(fonts);
        self.stale = true;
        Ok(())
    }

    /// Like [`Self::new`], with fonts already loaded: those measured with before the window
    /// existed, or another renderer's ([`Self::font_system`]).
    ///
    /// # Errors
    ///
    /// When the platform's presentation buffer cannot be created.
    pub fn with_font_system(
        window: Arc<Window>,
        background: Color,
        fonts: FontSystem,
    ) -> Result<Renderer, Error> {
        let presenter = Presenter::new(&window).map_err(Error::Surface)?;
        let scale = window.scale_factor() as f32;
        Ok(Self::with_target(
            Target::Window(window, Box::new(presenter)),
            fonts,
            scale,
            background,
        ))
    }

    /// Returns the fonts and glyph cache: what measures text outside a frame, and what a
    /// renderer created later may share ([`Self::with_font_system`], given a clone).
    pub fn font_system(&self) -> &FontSystem {
        &self.fonts
    }

    /// Switches to the fonts and glyph cache in `fonts`.
    pub fn set_font_system(&mut self, fonts: FontSystem) {
        self.fonts = fonts;
        self.stale = true;
    }

    /// Creates a renderer drawing into memory: `width` × `height` logical pixels at `scale`,
    /// with the default fonts. Its text is grayscale unless [`Self::set_text_antialias`] says
    /// otherwise, since the image may be shown on any display.
    ///
    /// # Errors
    ///
    /// When no usable font is found.
    pub fn offscreen(
        width: f32,
        height: f32,
        scale: f32,
        background: Color,
    ) -> Result<Renderer, Error> {
        Self::offscreen_with(width, height, scale, background, &FontSet::default())
    }

    /// Like [`Self::offscreen`], with the fonts and weights in `fonts`.
    ///
    /// # Errors
    ///
    /// When no usable font is found.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Font, FontSet, FontSpec, FontStack, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut fonts = FontSet::default();
    /// let terminal = fonts.add(FontStack::monospaced(vec![FontSpec::Name("Menlo".into())]));
    /// let mut renderer = Renderer::offscreen_with(200.0, 100.0, 2.0, Color::hex(0), &fonts)?;
    /// renderer.draw(|frame| {
    ///     let clip = frame.bounds();
    ///     frame.text(Font::new(terminal, 13.0), (4.0, 20.0), "$ ls", Color::hex(0xffffff), clip);
    /// });
    /// # Ok(())
    /// # }
    /// ```
    pub fn offscreen_with(
        width: f32,
        height: f32,
        scale: f32,
        background: Color,
        fonts: &FontSet,
    ) -> Result<Renderer, Error> {
        let preload = FontPreload::new(fonts)?;
        Ok(Self::offscreen_with_preload(
            width, height, scale, background, preload,
        ))
    }

    /// Creates an offscreen renderer with the given physical pixel dimensions.
    ///
    /// Use the pixel size of the host's texture directly, even at fractional display scales.
    /// The logical bounds are the pixel dimensions divided by `scale`. A nonpositive or
    /// nonfinite scale uses 1. Sizes too large to represent give an empty image.
    ///
    /// # Errors
    ///
    /// Returns an error when no usable font can be found.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let renderer = Renderer::offscreen_physical(901, 600, 1.75, Color::hex(0xffffff))?;
    /// assert_eq!(renderer.logical_size(), (901.0 / 1.75, 600.0 / 1.75));
    /// # Ok(())
    /// # }
    /// ```
    pub fn offscreen_physical(
        width_px: u32,
        height_px: u32,
        scale: f32,
        background: Color,
    ) -> Result<Renderer, Error> {
        Self::offscreen_physical_with(width_px, height_px, scale, background, &FontSet::default())
    }

    /// Creates a renderer like [`Self::offscreen_physical`] with the fonts and weights in `fonts`.
    ///
    /// # Errors
    ///
    /// Returns an error when no usable font can be found.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, FontSet, FontSpec, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut fonts = FontSet::default();
    /// fonts.ui.push(FontSpec::Name("Georgia".into()));
    /// let r = Renderer::offscreen_physical_with(901, 600, 1.75, Color::hex(0), &fonts)?;
    /// assert_eq!(r.snapshot().unwrap().width, 901);
    /// # Ok(())
    /// # }
    /// ```
    pub fn offscreen_physical_with(
        width_px: u32,
        height_px: u32,
        scale: f32,
        background: Color,
        fonts: &FontSet,
    ) -> Result<Renderer, Error> {
        let fonts = FontSystem::new(fonts)?;
        let target = Self::image_target((width_px, height_px));
        Ok(Self::with_target(
            target,
            fonts,
            valid_scale(scale),
            background,
        ))
    }

    /// Like [`Self::offscreen_with`], with fonts loaded ahead by [`FontPreload`].
    ///
    /// The fonts are already loaded, so this cannot fail.
    pub fn offscreen_with_preload(
        width: f32,
        height: f32,
        scale: f32,
        background: Color,
        fonts: FontPreload,
    ) -> Renderer {
        let scale = valid_scale(scale);
        let target = Self::image_target(image_pixels(width, height, scale));
        Self::with_target(target, FontSystem::from_preload(fonts), scale, background)
    }

    fn image_target((w, h): (u32, u32)) -> Target {
        let (w, h) = image_size(w, h);
        Target::Image(Images {
            images: vec![Snapshot::blank(w, h)],
            last: 0,
            drawn: vec![0],
            serial: 0,
        })
    }

    fn with_target(target: Target, fonts: FontSystem, scale: f32, background: Color) -> Renderer {
        let text_antialias = match target {
            Target::Window(..) => TextAntialias::System,
            Target::Image(_) => TextAntialias::Grayscale,
        };
        let contrast = fonts.0.borrow().contrast();
        Renderer {
            target,
            fonts,
            strokes: StrokeCache::new(),
            scratch: Scratch::default(),
            transparent: false,
            gamma: gammas_for(contrast),
            contrast,
            text_antialias,
            scale,
            display: scale,
            zoom: 1.0,
            background: background.argb(),
            cover: None,
            base: Vec::new(),
            pending: Pending::default(),
            threads: 0,
            damage: None,
            moved: None,
            history: VecDeque::new(),
            changed: Region::EMPTY,
            stale: true,
            wallpaper: None,
            wall_map: (Vec::new(), Vec::new()),
            wall_span: (IRect::new(0, 0, 0, 0), 0.0),
            wall_rects: Vec::new(),
            row: Vec::new(),
            seam: Vec::new(),
        }
    }

    /// Rotates `buffers` offscreen images, imitating a window's buffers.
    #[doc(hidden)]
    #[must_use]
    pub fn with_buffers(mut self, buffers: usize) -> Renderer {
        if let Target::Image(images) = &mut self.target {
            // Preserve the last completed frame even when its slot is being removed.
            images.images.swap(0, images.last);
            images.last = 0;
            let (w, h) = (images.images[0].width, images.images[0].height);
            images.images.resize_with(buffers.max(1), || Snapshot::blank(w, h));
            images.drawn = vec![0; images.images.len()];
            self.history.clear();
        }
        self
    }

    /// Returns the last completed offscreen frame, or `None` for a window.
    ///
    /// Changing the image's physical size leaves a blank snapshot until the next draw.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        match &self.target {
            Target::Window(..) => None,
            Target::Image(images) => Some(&images.images[images.last]),
        }
    }

    /// Keeps per-pixel alpha in the frames [`Self::draw`] draws, or stops doing so.
    ///
    /// Such a frame has no background: what is not painted stays clear, and the pixels are
    /// premultiplied by their alpha in sRGB-encoded space. The background color still chooses
    /// how text is drawn, and a [wallpaper](Self::set_wallpaper) does not show. Canvases keep
    /// alpha, so a frame is drawn once, whatever it changes.
    ///
    /// A window shows the alpha only if it was created for it: transparent on macOS and Wayland,
    /// with a visual that has alpha, under a compositing manager, on X11, and without decorations
    /// on Windows, where the frames cover the whole window. Where the window system cannot show
    /// it, as on the web, the renderer stays opaque; see [`Self::is_transparent`].
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Rect, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(8.0, 8.0, 1.0, Color::hex(0xffffff))?;
    /// renderer.set_transparent(true);
    /// renderer.draw(|frame| frame.rect(Rect::new(4.0, 0.0, 4.0, 8.0), Color::hex(0x2563eb)));
    /// let pixels = &renderer.snapshot().unwrap().pixels;
    /// assert_eq!(pixels[0] >> 24, 0);
    /// assert_eq!(pixels[7], 0xff25_63eb);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_transparent(&mut self, transparent: bool) {
        let transparent = match &mut self.target {
            Target::Window(_, presenter) => presenter.set_transparent(transparent),
            Target::Image(_) => transparent,
        };
        self.stale |= transparent != self.transparent;
        self.transparent = transparent;
    }

    /// Returns whether frames keep per-pixel alpha; see [`Self::set_transparent`].
    pub fn is_transparent(&self) -> bool {
        self.transparent
    }

    /// Returns whether the next frame is drawn whole whatever damage is declared: the first one,
    /// and the one after [`Self::invalidate`] or a change of size, scale, background, fonts or
    /// text antialiasing.
    pub fn is_invalidated(&self) -> bool {
        self.stale
    }

    /// Tells the renderer that the window's state changed other than in size: it was shown, or
    /// its level, decorations or the like were set. On Windows such a change can undo what shows
    /// a transparent window, and the last frame is presented again. Does nothing elsewhere.
    pub fn window_changed(&mut self) {
        if let Target::Window(_, presenter) = &mut self.target {
            presenter.restore();
        }
    }

    /// Sets the background color.
    pub fn set_background(&mut self, background: Color) {
        // Cheap when unchanged, so it may be set every frame.
        if self.background != background.argb() {
            self.stale = true;
            self.background = background.argb();
        }
    }

    /// Sets how text is antialiased. A window follows the system by default, and an offscreen
    /// renderer draws grayscale.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer, TextAntialias};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// assert_eq!(renderer.text_antialias(), TextAntialias::Grayscale);
    /// // As a window would draw on this system.
    /// renderer.set_text_antialias(TextAntialias::System);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_text_antialias(&mut self, antialias: TextAntialias) {
        self.stale |= antialias != self.text_antialias;
        self.text_antialias = antialias;
    }

    /// Returns how text is antialiased; see [`Self::set_text_antialias`].
    pub fn text_antialias(&self) -> TextAntialias {
        self.text_antialias
    }

    /// Returns the scale factor: physical pixels per logical pixel, including the zoom.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Returns the zoom factor (1 for none).
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// assert_eq!(renderer.zoom(), 1.0);
    /// renderer.set_zoom(1.5);
    /// assert_eq!(renderer.zoom(), 1.5);
    /// # Ok(())
    /// # }
    /// ```
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Sets the zoom (1 for none), scaling everything drawn.
    ///
    /// The window keeps its physical size, so its logical size shrinks or grows. Glyphs are
    /// rasterized at the new size and stay sharp.
    pub fn set_zoom(&mut self, zoom: f32) {
        let zoom = valid_scale(zoom);
        if zoom == self.zoom {
            return;
        }
        self.stale = true;
        self.scale = self.display * zoom;
        self.zoom = zoom;
    }

    /// Sets or removes the window background image.
    ///
    /// It shows through the background, the base layer ([`Self::base_next_frame`]) and what a
    /// frame fills as a surface ([`Frame::surface`]); everything else draws over it as usual.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use cpui_render::{Color, Rect, Renderer, Wallpaper, WallpaperFit};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// let rgba = [255, 0, 0, 255, 0, 0, 255, 255];
    /// let image = Wallpaper::new(2, 1, &rgba, 0.2, WallpaperFit::Fill).map(Arc::new);
    /// renderer.set_wallpaper(image);
    /// renderer.draw(|frame| {
    ///     // A pane of the window shows the image; the card on it does not.
    ///     frame.surface(Rect::new(0.0, 0.0, 60.0, 100.0), Color::hex(0xf4f4f5));
    ///     frame.rounded(Rect::new(80.0, 20.0, 100.0, 60.0), 8.0, Color::hex(0xffffff));
    /// });
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_wallpaper(&mut self, wallpaper: Option<Arc<Wallpaper>>) {
        self.wallpaper = wallpaper;
        self.wall_map.0.clear();
        self.stale = true;
    }

    /// Returns the background image, if any.
    pub fn wallpaper(&self) -> Option<&Arc<Wallpaper>> {
        self.wallpaper.as_ref()
    }

    /// Draws with `threads` threads: 1 disables parallelism, 0 (default) decides by area.
    #[doc(hidden)]
    #[must_use]
    pub fn with_threads(mut self, threads: usize) -> Renderer {
        self.threads = threads;
        self
    }

    /// Hints glyph outlines or not, whatever the platform's default; call before drawing text.
    #[doc(hidden)]
    #[must_use]
    pub fn with_hinting(self, hinting: bool) -> Renderer {
        self.fonts.0.borrow_mut().hinting = hinting;
        self
    }

    /// Redraws the whole next frame, ignoring the declared damage.
    pub fn invalidate(&mut self) {
        self.stale = true;
    }

    /// Updates the size and scale factor; call when either changes. Does nothing offscreen.
    pub fn resize(&mut self) {
        let Target::Window(window, presenter) = &mut self.target else {
            return;
        };
        let size = present::surface_size(window);
        let scale = window.scale_factor();

        let before = (presenter.size(), self.scale);
        self.display = scale as f32;
        self.scale = self.display * self.zoom;
        // The buffer's pixel density follows the display, not the zoom.
        presenter.resize(size.width, size.height, scale);
        self.stale |= (presenter.size(), self.scale) != before;
    }

    /// Resizes an offscreen image in logical pixels, keeping its fonts, zoom and drawing settings.
    ///
    /// The display scale determines the physical image size before zoom. A nonpositive or
    /// nonfinite scale uses 1. Nonpositive dimensions give an empty image. Changing the physical
    /// size or scale redraws the whole next frame. Does nothing for a window.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(200.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// renderer.resize_offscreen(320.0, 180.0, 1.5);
    /// assert_eq!(renderer.snapshot().unwrap().width, 480);
    /// # Ok(())
    /// # }
    /// ```
    pub fn resize_offscreen(&mut self, width: f32, height: f32, scale: f32) {
        let scale = valid_scale(scale);
        let (w, h) = image_pixels(width, height, scale);
        self.resize_offscreen_physical(w, h, scale);
    }

    /// Resizes an offscreen image in physical pixels, keeping its fonts, zoom and drawing settings.
    ///
    /// A change in scale alone keeps the buffers and redraws the whole next frame.
    /// A nonpositive or nonfinite scale uses 1. Sizes too large to represent give an empty image.
    /// Does nothing for a window.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut r = Renderer::offscreen(320.0, 180.0, 1.0, Color::hex(0))?;
    /// r.resize_offscreen_physical(915, 908, 1.75);
    /// let image = r.snapshot().unwrap();
    /// assert_eq!((image.width, image.height), (915, 908));
    /// # Ok(())
    /// # }
    /// ```
    pub fn resize_offscreen_physical(&mut self, width_px: u32, height_px: u32, scale: f32) {
        let Target::Image(images) = &mut self.target else {
            return;
        };
        let scale = valid_scale(scale);
        let (w, h) = image_size(width_px, height_px);
        let first = &images.images[0];
        if (w, h) != (first.width, first.height) {
            for image in &mut images.images {
                image.resize(w, h);
            }
            images.drawn.fill(0);
        } else if scale == self.display {
            return;
        }
        self.display = scale;
        self.scale = scale * self.zoom;
        // Hints and uploads for the old viewport no longer describe this image.
        self.base.clear();
        self.cover = None;
        self.changed.clear();
        self.stale = true;
    }

    /// Sets how long an Apple window keeps its spare `IOSurface` after each presentation.
    ///
    /// Applies from the next presented frame. `None` restores the two-second default. Durations
    /// below 100 ms use 100 ms so an animation can reuse its buffers. The displayed surface
    /// is unaffected. Does nothing offscreen or on other platforms.
    ///
    /// A short timeout can lower the memory footprint between frames at the cost of extra
    /// wake-ups. Schedule idle work using [`Self::purgeable_at`] after each presentation
    /// and each call to [`Self::make_idle_purgeable`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// # fn configure(renderer: &mut cpui_render::Renderer) {
    /// renderer.set_spare_surface_idle_timeout(Some(Duration::from_millis(200)));
    /// # }
    /// ```
    pub fn set_spare_surface_idle_timeout(&mut self, timeout: Option<Duration>) {
        #[cfg(target_vendor = "apple")]
        if let Target::Window(_, presenter) = &mut self.target {
            presenter.set_spare_surface_idle_timeout(timeout);
        }
        #[cfg(not(target_vendor = "apple"))]
        let _ = timeout;
    }

    /// Returns when to call [`Self::make_idle_purgeable`], or `None` once done or offscreen.
    ///
    /// Drawing may stop before then, so schedule a wake-up. Check again after each call
    /// to [`Self::make_idle_purgeable`], as another buffer may be due later.
    pub fn purgeable_at(&self) -> Option<crate::Instant> {
        match &self.target {
            Target::Window(_, presenter) => presenter.purgeable_at(),
            _ => None,
        }
    }

    /// Releases the drawing buffers a peak frame grew, marks all but the displayed buffer purgeable
    /// on Apple platforms, and elsewhere releases the window buffers (except Wayland) until the
    /// next frame.
    ///
    /// On Apple platforms, drawing buffers are released after two idle seconds even if the
    /// [spare surface](Self::set_spare_surface_idle_timeout) has a different timeout.
    pub fn make_idle_purgeable(&mut self) {
        if let Target::Window(_, presenter) = &mut self.target {
            #[cfg(target_vendor = "apple")]
            if !presenter.make_idle_purgeable(crate::Instant::now()) {
                return;
            }
            #[cfg(not(target_vendor = "apple"))]
            presenter.make_idle_purgeable();
        }
        self.release_scratch();
    }

    /// Releases the buffers a peak frame grew, which an idle or hidden renderer needs no longer.
    fn release_scratch(&mut self) {
        self.seam = Vec::new();
        self.row = Vec::new();
        self.wall_rects = Vec::new();
        self.pending = Pending::default();
        self.scratch = Scratch::default();
    }

    /// Returns and resets the count of presentation buffers whose content the system reclaimed
    /// while purgeable; always 0 except on Apple platforms.
    pub fn take_reclaimed(&mut self) -> u32 {
        match &mut self.target {
            Target::Window(_, presenter) => presenter.take_reclaimed(),
            Target::Image(_) => 0,
        }
    }

    /// Sets whether the window is in the foreground (focused and not fully covered).
    ///
    /// On Apple platforms, going to the background marks idle buffers purgeable at once.
    pub fn set_foreground(&mut self, foreground: bool) {
        if let Target::Window(_, presenter) = &mut self.target {
            presenter.set_foreground(foreground);
        }
    }

    /// Sets whether the window is fully invisible (covered, minimized, or on another desktop).
    ///
    /// The drawing buffers are released. Apple platforms make the displayed buffer purgeable too,
    /// except on macOS while the window is still on screen, only covered or on another desktop:
    /// Mission Control shows what it holds. Do not draw while invisible, and redraw as soon as it
    /// is visible, as the content may be gone. Does nothing offscreen.
    pub fn set_occluded(&mut self, occluded: bool) {
        if occluded {
            self.release_scratch();
        }
        if let Target::Window(window, presenter) = &mut self.target {
            self.stale |= presenter.set_occluded(occluded, window);
        }
    }

    // Damage and scroll copies use the same physical bounds. A resize invalidates both.
    fn pixel_bounds(&self) -> IRect {
        let (w, h) = match &self.target {
            Target::Window(_, presenter) => presenter.size(),
            Target::Image(images) => (images.images[0].width, images.images[0].height),
        };
        IRect::new(0, 0, w as i32, h as i32)
    }

    /// Returns the size of the window or offscreen image in logical pixels.
    pub fn logical_size(&self) -> (f32, f32) {
        let bounds = self.pixel_bounds();
        (bounds.x1 as f32 / self.scale, bounds.y1 as f32 / self.scale)
    }

    /// Declares that the next [`Self::draw`] covers `rect` with opaque content, so the background
    /// fill skips it (less one pixel per side).
    pub fn cover_next_frame(&mut self, rect: Rect) {
        self.cover = Some(rect);
    }

    /// Declares the rectangles [`Frame::base`] draws next frame, filled with the background.
    ///
    /// Ignored if any color is not opaque. A full redraw with a declaration ignores
    /// [`Self::cover_next_frame`].
    pub fn base_next_frame(&mut self, rects: &[(Rect, Color)]) {
        self.base.clear();
        if rects.iter().all(|(_, color)| color.a >= 1.0) {
            let scale = self.scale;
            (self.base).extend(rects.iter().map(|&(r, c)| (r.to_pixels(scale), c.argb())));
        }
    }

    /// The most rectangles [`Self::changed_rects`] returns.
    ///
    /// # Examples
    ///
    /// ```
    /// assert_eq!(cpui_render::Renderer::MAX_CHANGED_RECTS, 16);
    /// ```
    pub const MAX_CHANGED_RECTS: usize = crate::region::MAX;

    /// Returns where the last frame drawn may differ from the one before it: what to upload to
    /// keep a copy of the image, such as a texture, up to date. None when it changed nothing;
    /// the whole image when no damage was declared for it, as after a resize.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Rect, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(100.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// renderer.draw(|_| {});
    /// renderer.damage_next_frame(Rect::new(10.0, 10.0, 20.0, 20.0));
    /// renderer.draw(|_| {});
    /// let areas: Vec<_> = renderer.changed_rects().map(|r| (r.width, r.height)).collect();
    /// assert_eq!(areas, [(20, 20)]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn changed_rects(&self) -> impl Iterator<Item = PixelRect> + '_ {
        self.changed.iter().copied().map(PixelRect::from)
    }

    /// Declares that only `rect` (logical pixels) changes next frame; calls accumulate.
    ///
    /// Without a declaration the whole frame is redrawn. With one, only these areas and those the
    /// current buffer missed are redrawn.
    pub fn damage_next_frame(&mut self, rect: Rect) {
        let area = rect.to_pixels_outer(self.scale).intersect(self.pixel_bounds());
        self.damage.get_or_insert(Region::EMPTY).add(area);
    }

    /// Declares that the pixels in `area` move by `(dx, dy)` next frame, as when the content of a
    /// scroll area scrolls, so that they are copied instead of drawn again; logical pixels.
    ///
    /// The renderer redraws what comes into view, and the pixels `area` covers only in part. Declare
    /// whatever else changes in `area` with [`Self::damage_next_frame`]. Pixels are copied for one
    /// area per frame, when the move is whole physical pixels; otherwise, and when a wallpaper
    /// shows, `area` is redrawn whole.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Rect, Renderer};
    ///
    /// # fn main() -> Result<(), cpui_render::Error> {
    /// let mut renderer = Renderer::offscreen(100.0, 100.0, 1.0, Color::hex(0xffffff))?;
    /// let item = |y| Rect::new(10.0, y, 20.0, 20.0);
    /// renderer.draw(|frame| frame.rect(item(30.0), Color::hex(0x2563eb)));
    /// // The content scrolls up by 10: only the bottom 10 rows are drawn again.
    /// renderer.scroll_next_frame(Rect::new(0.0, 0.0, 100.0, 100.0), 0.0, -10.0);
    /// renderer.draw(|frame| frame.rect(item(20.0), Color::hex(0x2563eb)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn scroll_next_frame(&mut self, area: Rect, dx: f32, dy: f32) {
        if (dx, dy) == (0.0, 0.0) || area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let scale = self.scale;
        let whole = |v: f32| (v * scale - (v * scale).round()).abs() < 1e-3;
        // Edges between pixels, within rounding error, or the nearest one inside the area.
        let edge = |v: f32, inward: fn(f32) -> f32| match whole(v) {
            true => pixel_round(v * scale),
            false => pixel(inward(v * scale)),
        };
        // Only visible pixels can be copied. Clip before finding the exposed edges.
        let bounds = self.pixel_bounds();
        let outer = area.to_pixels_outer(scale).intersect(bounds);
        let inner = IRect {
            x0: edge(area.x, f32::ceil),
            y0: edge(area.y, f32::ceil),
            x1: edge(area.right(), f32::floor),
            y1: edge(area.bottom(), f32::floor),
        }
        .intersect(bounds);
        let by = ((dx * scale).round() as i32, (dy * scale).round() as i32);
        let copied = self.moved.is_none()
            && whole(dx)
            && whole(dy)
            && by.0.unsigned_abs() < inner.width() as u32
            && by.1.unsigned_abs() < inner.height() as u32;
        let damage = self.damage.get_or_insert(Region::EMPTY);
        if !copied {
            damage.add(outer);
            return;
        }
        self.moved = Some((inner, by));
        // Redraw both the newly exposed pixels and the partially covered fringe.
        damage.add_except(outer, inner.copy_destination(by));
    }

    /// Draws a frame and presents it (offscreen, only into the image).
    ///
    /// Fills the background and [`Self::base_next_frame`] rectangles, then calls `paint`. With
    /// [`Self::damage_next_frame`], `paint` runs once per damaged rectangle, clipped to it. A
    /// change of background, scale or size redraws the whole frame.
    ///
    /// Returns `true` once drawn. Returns `false` without calling `paint` when no presentation
    /// buffer is free; retry at the next refresh, declaring damage, cover and base again.
    pub fn draw(&mut self, user: impl FnMut(&mut Frame<'_>)) -> bool {
        self.draw_frame(false, user)
    }

    /// Draws a frame. On Windows only an application frame may skip presenting an unchanged opaque
    /// window. A system redraw must pass `false`, even if its update rect is already clear.
    #[doc(hidden)]
    pub fn draw_frame(&mut self, _app_frame: bool, mut user: impl FnMut(&mut Frame<'_>)) -> bool {
        let needs_resize = match &self.target {
            Target::Window(window, presenter) => {
                let size = present::surface_size(window);
                let scale = window.scale_factor();
                size.width > 0
                    && size.height > 0
                    && ((size.width, size.height) != presenter.size()
                        || (scale as f32 - self.display).abs() > f32::EPSILON)
            }
            Target::Image(_) => false,
        };
        if needs_resize {
            self.resize();
        }
        let contrast = self.fonts.0.borrow().contrast();
        if contrast != self.contrast {
            self.contrast = contrast;
            self.gamma = gammas_for(contrast);
            self.stale = true;
        }
        self.changed.clear();
        if !self.stale
            && self.damage.as_ref().is_some_and(Region::is_empty)
            && match &self.target {
                Target::Window(_, presenter) => presenter.retains(
                    #[cfg(windows)]
                    _app_frame,
                ),
                Target::Image(_) => true,
            }
        {
            (self.damage, self.cover, self.moved) = (None, None, None);
            self.base.clear();
            return true;
        }
        let (w, h) = self.logical_size();
        let bounds = Rect::new(0.0, 0.0, w, h);
        let mut glyphs = self.fonts.0.borrow_mut();
        glyphs.note_scale(self.scale);
        glyphs.new_frame();
        let glyphs = &mut *glyphs;
        let (strokes, gamma) = (&mut self.strokes, &self.gamma);
        let antialias = self.text_antialias;
        let scratch = &mut self.scratch;
        scratch.corners.clear();
        let (scale, transparent) = (self.scale, self.transparent);
        // A frame that keeps alpha has no background: what is not painted stays clear.
        let background = if transparent { 0 } else { self.background };
        let cover = self.cover.take().filter(|_| !transparent).map(|rect| {
            let mut area = rect.to_pixels(scale);
            (area.x0, area.y0, area.x1, area.y1) =
                (area.x0 + 1, area.y0 + 1, area.x1 - 1, area.y1 - 1);
            Covered::new(area, [0.0; 4])
        });
        let declared = self.damage.take();
        let requested = declared.as_ref().filter(|_| !self.stale);
        let moved = self.moved.take().filter(|_| !self.stale);
        let history = &self.history;
        let based: &[(IRect, u32)] = if transparent { &[] } else { &self.base };
        let (pending, threads) = (&mut self.pending, self.threads);
        let threads_for = |pixels: usize| thread_count(threads, pixels);
        // Returns what it painted, `None` for the whole canvas.
        let wallpaper = if transparent {
            None
        } else {
            self.wallpaper.as_deref()
        };
        let (wall_map, wall_span) = (&mut self.wall_map, &mut self.wall_span);
        let (wall_rects, row, seam) = (&mut self.wall_rects, &mut self.row, &mut self.seam);
        let mut image = None;
        let mut paint = |mut canvas: Canvas<'_>, age: Option<u32>| {
            let all = IRect::new(0, 0, canvas.width as i32, canvas.height as i32);
            image = Some(all);
            canvas.alpha = transparent;
            if let Some(wallpaper) = wallpaper {
                let size = (canvas.width, canvas.height);
                if (wall_map.0.len(), wall_map.1.len()) != size || wall_span.1 != scale {
                    *wall_span = (wallpaper.map(size, scale, wall_map), scale);
                }
            }
            let wall = wallpaper.map(|wallpaper| Wall {
                px: &wallpaper.px,
                width: wallpaper.width,
                xmap: &wall_map.0,
                ymap: &wall_map.1,
                span: wall_span.0,
                keep: wallpaper.keep(),
            });
            // The image shows through the background and the base layer.
            let tinted = |argb: u32| wall.map(|wall| wall.tinted(Color::hex(argb & 0x00ff_ffff)));
            // Draws the frame onto `canvas`, already cleared to what lies under it.
            let mut draw = |canvas: Canvas<'_>| {
                let mut frame = Frame {
                    pending: (canvas.threads > 1).then_some(&mut *pending),
                    canvas,
                    glyphs: &mut *glyphs,
                    strokes: &mut *strokes,
                    scratch: &mut *scratch,
                    gamma,
                    antialias,
                    opaque: !transparent,
                    scale,
                    bounds,
                    limit: all,
                    shift: (0, 0),
                    origin: (0, 0),
                    opacity: 1.0,
                    row: None,
                    background,
                    based,
                    toward: None,
                    wall,
                };
                user(&mut frame);
                frame.flush();
            };
            // Pulse macOS: physical bands retain the coordinate system of
            // the whole window. Rebuild their base before drawing the UI.
            #[cfg(target_os = "macos")]
            if canvas.region != all {
                let clip = canvas.region;
                canvas.fill(background);
                for &(area, color) in based {
                    canvas.rect(area, color | 0xff00_0000, clip, None, None);
                }
                draw(canvas);
                return None;
            }
            // An `age`-frames-old buffer needs the later changes; unknown or too old redraws all.
            let total = i64::from(all.x1) * i64::from(all.y1);
            if let Some(damage) = requested
                && let Some((mut region, moved)) = plan(damage, moved, age, wall.is_some(), history)
                && region.area() * 10 < total * PARTIAL_LIMIT
            {
                if let Some((rect, by)) = moved {
                    canvas.threads = threads_for(rect.pixels());
                    canvas.move_rect(rect, by, seam);
                }
                for &rect in region.iter() {
                    let rect = rect.intersect(all);
                    if rect.is_empty() {
                        continue;
                    }
                    let mut canvas = canvas.limited(rect);
                    canvas.threads = threads_for(rect.pixels());
                    if transparent {
                        // Clearing the pixels, not blending the background into them.
                        canvas.clear(rect);
                    } else {
                        let fill = tinted(background);
                        canvas.rect(rect, background | 0xff00_0000, rect, cover, fill);
                    }
                    for &(area, color) in based {
                        canvas.rect(area, color, rect, None, tinted(color));
                    }
                    draw(canvas);
                }
                // Report copied pixels to the presenter without painting them again.
                if let Some((rect, _)) = moved {
                    region.add(rect);
                }
                return Some(region);
            }

            canvas.threads = threads_for(all.pixels());
            // With the image, the buffer is still written once.
            if let Some(fill) = tinted(background) {
                let (wall, k) = (fill.wall, fill.k);
                wall_rects.clear();
                wall_rects.extend(based.iter().filter_map(|&(r, c)| Some((r, tinted(c)?.k))));
                if based.is_empty() && cover.is_some() {
                    canvas.rect(all, k, all, cover, Some(fill));
                } else {
                    // Where the image does not reach, fill as without it first.
                    if wall.span != all {
                        canvas.fill_layered(background, based);
                    }
                    canvas.wall_layered(wall, k, wall_rects, row);
                }
            } else if based.is_empty() {
                canvas.fill_except(background, cover);
            } else {
                canvas.fill_layered(background, based);
            }
            draw(canvas);
            None
        };

        // A presenter that finds no buffer returns without painting.
        let drawn = match &mut self.target {
            #[cfg(target_os = "macos")]
            Target::Window(window, presenter) if !transparent && wallpaper.is_none() => {
                // Scrolling moves old pixels, so redraw all visible bands for it.
                let damage = if moved.is_none() { requested } else { None };
                let ok = presenter.layers(damage, &mut paint);
                if ok {
                    window.pre_present_notify();
                }
                ok
            }
            Target::Window(window, presenter) => presenter.frame(|canvas, age| {
                let painted = paint(canvas, age);
                window.pre_present_notify();
                painted
            }),
            Target::Image(images) => {
                let k = (images.last + 1) % images.images.len();
                let drawn = images.drawn[k];
                let age = (drawn != 0).then(|| (images.serial + 1 - drawn) as u32);
                let image = &mut images.images[k];
                let (w, h) = (image.width as usize, image.height as usize);
                let _ = paint(Canvas::new(&mut image.pixels, w, h, w), age);
                images.serial += 1;
                (images.drawn[k], images.last) = (images.serial, k);
                true
            }
        };
        self.base.clear();
        if drawn && let Some(image) = image {
            // Against the last frame, not what a rotating buffer had to catch up on.
            if let Some(damage) = requested {
                self.changed.merge(damage);
                if let Some((rect, _)) = moved {
                    self.changed.add(rect);
                }
                // A single offscreen buffer is always current. Only rotating buffers need history.
                if !matches!(&self.target, Target::Image(images) if images.images.len() == 1) {
                    if self.history.len() == HISTORY {
                        self.history.pop_back();
                    }
                    self.history.push_front(Change {
                        damage: *damage,
                        moved,
                    });
                }
            } else {
                self.changed.add(image);
                self.history.clear();
            }
            self.stale = false;
        } else if drawn {
            // Nothing of this frame reached a buffer: the next one draws everything.
            self.stale = true;
        }
        drawn
    }
}

impl Renderer {
    /// Draws a `width` × `height` (logical pixels) image on a transparent background, at the
    /// current scale, such as an icon for a system menu; returns premultiplied pixels.
    ///
    /// The canvas keeps alpha, so the frame is drawn once.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Color, Rect, Renderer};
    ///
    /// let Ok(mut renderer) = Renderer::offscreen(10.0, 10.0, 2.0, Color::hex(0xffffff)) else {
    ///     return;
    /// };
    /// let icon = renderer.draw_transparent(16.0, 16.0, |frame| {
    ///     frame.rounded(Rect::new(2.0, 2.0, 12.0, 12.0), 3.0, Color::hex(0x2563eb));
    /// });
    /// assert_eq!((icon.width, icon.height), (32, 32));
    /// assert_eq!(icon.pixels[0] >> 24, 0);
    /// ```
    pub fn draw_transparent(
        &mut self,
        width: f32,
        height: f32,
        mut paint: impl FnMut(&mut Frame<'_>),
    ) -> Snapshot {
        // Clear, and drawn once: the canvas keeps alpha.
        let mut image = Snapshot::blank(
            (width * self.scale).round() as u32,
            (height * self.scale).round() as u32,
        );
        let (w, h) = (image.width as usize, image.height as usize);
        let mut glyphs = self.fonts.0.borrow_mut();
        glyphs.note_scale(self.scale);
        glyphs.new_frame();
        let bounds = Rect::new(0.0, 0.0, width, height);
        {
            let mut canvas = Canvas::new(&mut image.pixels, w, h, w);
            canvas.alpha = true;
            canvas.threads = thread_count(self.threads, w * h);
            let mut frame = Frame {
                pending: (canvas.threads > 1).then_some(&mut self.pending),
                canvas,
                glyphs: &mut glyphs,
                strokes: &mut self.strokes,
                scratch: &mut self.scratch,
                gamma: &self.gamma,
                antialias: self.text_antialias,
                opaque: false,
                scale: self.scale,
                bounds,
                limit: IRect::new(0, 0, w as i32, h as i32),
                shift: (0, 0),
                origin: (0, 0),
                opacity: 1.0,
                row: None,
                background: 0,
                based: &[],
                toward: None,
                wall: None,
            };
            paint(&mut frame);
            frame.flush();
        }
        image
    }
}

#[cfg(test)]
mod tests;
