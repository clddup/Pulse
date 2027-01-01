// Pulse: keep the AppKit window and each input target intact. Instead of
// rotating full-window IOSurfaces, retain only the painted content per band.
use super::patches::{Patch, decompose};
use super::*;
use crate::draw::canvas::IRect;
use std::ffi::c_void;
const ROWS: usize = 104;
unsafe extern "C" {
    fn pulse_patch(
        parent: *const c_void,
        slot: usize,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        src: *const u32,
        stride: usize,
        columns: usize,
    ) -> i32;
    #[cfg(feature = "verify-layers")]
    fn pulse_verify(
        parent: *const c_void,
        pixels: *const u32,
        width: usize,
        height: usize,
    ) -> usize;
    fn pulse_trim(parent: *const c_void, count: usize);
}

#[derive(Default)]
pub(super) struct Scene {
    bands: Vec<Retained<CALayer>>,
    scratch: Vec<u32>,
    background: Vec<u32>,
    patches: Vec<Patch>,
    extents: Vec<(usize, usize)>,
    pub(super) valid: bool,
}

impl Scene {
    fn truncate(&mut self, n: usize) {
        while self.bands.len() > n {
            self.bands.pop().unwrap().removeFromSuperlayer();
        }
    }
    pub(super) fn clear(&mut self) {
        self.truncate(0);
        *self = Self::default();
    }
    fn apply(&mut self, root: &CALayer, slot: usize, top: usize, w: usize, h: usize) -> bool {
        if self.bands.len() == slot {
            let band = CALayer::new();
            band.setGeometryFlipped(false);
            root.addSublayer(&band);
            self.bands.push(band);
        }
        let band = &self.bands[slot];
        let scale = root.contentsScale();
        if band.contentsScale() != scale {
            band.setContentsScale(scale);
        }
        let mut frame = root.bounds();
        frame.origin = CGPoint::new(0., top as f64 / scale);
        frame.size.width = w as f64 / scale;
        frame.size.height = h as f64 / scale;
        if band.frame() != frame {
            band.setFrame(frame);
        }
        let parent = Retained::as_ptr(band).cast();
        decompose(
            &self.scratch,
            w,
            &mut self.background,
            &mut self.patches,
            &mut self.extents,
        );
        // SAFETY: the layer is owned by this scene on the main thread. The
        // bridge copies each source row before returning and retains no Rust
        // pointers. Background has h pixels; patches are inside the w*h band.
        unsafe {
            if pulse_patch(parent, 0, 0, 0, w, h, self.background.as_ptr(), 1, 1) == 0 {
                return false;
            }
            for (i, p) in self.patches.iter().enumerate() {
                let src = &self.scratch[p.y * w + p.x..];
                debug_assert!(src.len() >= (p.height - 1) * w + p.width);
                if pulse_patch(
                    parent,
                    i + 1,
                    p.x,
                    p.y,
                    p.width,
                    p.height,
                    src.as_ptr(),
                    w,
                    p.width,
                ) == 0
                {
                    return false;
                }
            }
            pulse_trim(parent, 1 + self.patches.len());
        }
        true
    }
}
impl Presenter {
    pub(crate) fn layers(
        &mut self,
        damage: Option<&Region>,
        mut paint: impl FnMut(Canvas<'_>, Option<u32>) -> Option<Region>,
    ) -> bool {
        if self.resize_gate.defer(Instant::now) {
            return false;
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let shape = Canvas::new(&mut [], w, h, w).shape();
        let scene = &mut self.scene;
        let dirty = damage.filter(|_| scene.valid);
        #[cfg(feature = "verify-layers")]
        let reference = {
            let mut px = vec![0; w * h];
            paint(Canvas::new(&mut px, w, h, w), None);
            px
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if !scene.valid {
            // AppKit's view is already flipped. Flipping both the parent and
            // its children would reverse band order without reversing glyphs.
            self.layer.setGeometryFlipped(false);
            // SAFETY: nil detaches the previous IOSurface before changing backend.
            unsafe { self.layer.setContents(None) };
            self.surfaces.clear();
            (self.shown, self.spare, self.next) = (None, None, 0);
        }
        self.resize_gate.painting(Instant::now);
        let mut ok = true;
        for (i, top) in (0..h).step_by(ROWS).enumerate() {
            let rows = (h - top).min(ROWS);
            let area = IRect::new(0, top as i32, w as i32, rows as i32);
            if dirty.is_some_and(|d| !d.iter().any(|r| !r.intersect(area).is_empty())) {
                continue;
            }
            scene.scratch.resize(w * rows, 0);
            paint(Canvas::band(&mut scene.scratch, top, shape), None);
            if !scene.apply(&self.layer, i, top, w, rows) {
                ok = false;
                break;
            }
        }
        scene.truncate(h.div_ceil(ROWS));
        scene.valid = ok;
        CATransaction::commit();
        #[cfg(feature = "verify-layers")]
        {
            // SAFETY: the layer and full-frame reference are alive throughout this synchronous check.
            let errors = unsafe {
                pulse_verify(
                    Retained::as_ptr(&self.layer).cast(),
                    reference.as_ptr(),
                    w,
                    h,
                )
            };
            eprintln!("layers {w}x{h} different pixels: {errors}");
        }
        self.serial += 1;
        self.scratch_at = Some(Instant::now() + DRAW_IDLE);
        ok
    }
}
