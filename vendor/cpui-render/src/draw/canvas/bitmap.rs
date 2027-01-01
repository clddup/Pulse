//! Prepared bitmaps and nearest-neighbor sampling of visible rows.

use std::sync::{Arc, OnceLock};

use super::wide::{Coverage, coverage};
use super::{BLEND_COST, Canvas, IRect, wide};
use crate::parallel;

/// An RGBA image for repeated [drawing](crate::Frame::bitmap_scaled). The first draw
/// caches which rows are transparent or opaque. The original pixels stay in RGBA order.
///
/// # Examples
///
/// ```
/// use cpui_render::Bitmap;
/// let tile = Bitmap::from_rgba(1, 1, &[30, 40, 50, 255]).unwrap();
/// assert_eq!(tile.size(), (1, 1));
/// ```
pub struct Bitmap {
    size: (u32, u32),
    rgba: Arc<[u8]>,
    rows: OnceLock<Vec<Coverage>>,
}

impl Bitmap {
    /// Copies tightly packed, non-premultiplied RGBA rows. Returns `None` for an
    /// empty image or a byte count that does not match the dimensions.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::Bitmap;
    /// let tile = Bitmap::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 0, 0]).unwrap();
    /// ```
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        if rgba.is_empty() || Some(rgba.len()) != byte_len(width, height) {
            return None;
        }
        Some(Self::new((width, height), rgba.into()))
    }

    /// Share the UI bitmap's allocation. The UI also accepts empty placeholder images.
    #[doc(hidden)]
    pub fn from_shared_rgba(width: u32, height: u32, rgba: Arc<[u8]>) -> Option<Self> {
        if Some(rgba.len()) != byte_len(width, height) {
            return None;
        }
        Some(Self::new((width, height), rgba))
    }

    fn new(size: (u32, u32), rgba: Arc<[u8]>) -> Self {
        Self {
            size,
            rgba,
            rows: OnceLock::new(),
        }
    }

    fn rows(&self) -> &[Coverage] {
        self.rows.get_or_init(|| {
            self.rgba
                .as_chunks::<4>()
                .0
                .chunks_exact(self.size.0 as usize)
                .map(coverage)
                .collect()
        })
    }

    /// Returns the width and height in pixels.
    ///
    /// # Examples
    ///
    /// ```
    /// # use cpui_render::Bitmap;
    /// let tile = Bitmap::from_rgba(2, 2, &[255; 16]).unwrap();
    /// assert_eq!(tile.size(), (2, 2));
    /// ```
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The original straight RGBA pixels, shared with `cpui::Bitmap`.
    #[doc(hidden)]
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

pub(crate) fn byte_len(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)?.checked_mul(4)
}

pub(crate) enum Pixels<'a> {
    Rgba(&'a [u8]),
    Prepared(&'a Bitmap),
}

/// Pick the visible columns. At the natural width borrow the source row directly.
fn sample<'a>(
    src: &'a [[u8; 4]],
    line: &'a mut [[u8; 4]],
    left: usize,
    step: u64,
    known: Option<Coverage>,
) -> (&'a [[u8; 4]], Coverage) {
    let sampled = if step == 1 << 32 {
        &src[left..][..line.len()]
    } else {
        let mut at = left as u64 * step;
        for p in line.iter_mut() {
            *p = src[((at >> 32) as usize).min(src.len() - 1)];
            at += step;
        }
        &*line
    };
    (sampled, known.unwrap_or_else(|| coverage(sampled)))
}

impl Canvas<'_> {
    /// Samples fixed-point columns only once for all consecutive copies of a row. Chunks
    /// bound the scratch space regardless of the target width and keep it local to each band.
    pub(crate) fn scaled(
        &mut self,
        area: IRect,
        (width, height): (usize, usize),
        source: Pixels<'_>,
        opacity: u32,
        clip: IRect,
    ) {
        let Some(v) = self.visible(area, clip) else {
            return;
        };
        let (w, h) = (area.width(), area.height());
        if (w, h) == (width, height)
            && let Pixels::Rgba(data) = source
        {
            return self.rgba(area, data, opacity, clip);
        }
        let (data, rows) = match source {
            Pixels::Rgba(bytes) => (bytes, None),
            Pixels::Prepared(bitmap) => (bitmap.rgba.as_ref(), Some(bitmap.rows())),
        };
        let pixels = data.as_chunks::<4>().0;
        // Round up or a pixel on an exact source boundary samples the preceding column.
        let step = ((width as u64) << 32).div_ceil(w as u64);
        let left = (v.x0 - area.x0) as usize;
        let top = (v.y0 - area.y0) as usize;
        let (stride, threads, alpha) = (self.stride, self.threads, self.alpha);
        let work = v.pixels().saturating_mul(BLEND_COST);
        parallel::bands(
            self.lines(v.y0, v.y1),
            stride,
            threads,
            work,
            |start, band| {
                let mut scratch = [[0_u8; 4]; 512];
                let count = band.len().div_ceil(stride);
                let source_y =
                    |i: usize| ((top + start + i) as u64 * height as u64 / h as u64) as usize;
                let mut i = 0;
                while i < count {
                    let y = source_y(i);
                    let first = i;
                    i += 1;
                    while i < count && source_y(i) == y {
                        i += 1;
                    }
                    let known = rows.map(|rows| rows[y]);
                    if known == Some(Coverage::Clear) {
                        continue;
                    }
                    let src = &pixels[y * width..][..width];
                    let end = (i * stride).min(band.len());
                    let band = &mut band[first * stride..end];
                    for x in (0..v.width()).step_by(scratch.len()) {
                        let n = (v.width() - x).min(scratch.len());
                        let (sampled, kind) = sample(src, &mut scratch[..n], left + x, step, known);
                        if kind == Coverage::Clear {
                            continue;
                        }
                        let offset = v.x0 as usize + x;
                        for dst in band.chunks_mut(stride) {
                            let out = &mut dst[offset..][..n];
                            if kind == Coverage::Opaque && opacity == 255 {
                                wide::copy_rgba(out, sampled);
                            } else {
                                wide::write_rgba(out, sampled, opacity, alpha);
                            }
                        }
                    }
                }
            },
        );
    }
}
