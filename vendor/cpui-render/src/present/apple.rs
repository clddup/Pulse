//! Apple presentation: Pulse uses retained patches for opaque macOS windows.
//! Other windows keep the upstream IOSurface presenter.

#![allow(unsafe_code)] // IOSurface raw pointers and Objective-C messages

// Pulse: coalesce intermediate macOS window sizes before allocating IOSurfaces.
mod resize;
#[cfg(target_os = "macos")]
mod layers;
#[cfg(target_os = "macos")]
mod patches;

use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{MainThreadMarker, msg_send};
use objc2_core_foundation::{
    CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfacePurgeabilityState, IOSurfaceRef, kIOSurfaceBytesPerElement,
    kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityTopLeft};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::draw::canvas::Canvas;
use crate::region::Region;

/// `kCVPixelFormatType_32BGRA`, matching a little-endian `0xAARRGGBB`.
const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// From `<mach/kern_return.h>`.
const KERN_SUCCESS: i32 = 0;

/// The compositor may hold the displayed and the queued surface; the third is drawn.
const MAX_SURFACES: usize = 3;

/// Longest wait for a free surface before skipping the frame.
const SURFACE_WAIT: Duration = Duration::from_millis(4);

/// Keep buffers across frames of an animation.
const PURGEABLE_IDLE: Duration = Duration::from_millis(100);

/// Drawing buffers and, by default, the spare survive a caret blink.
const DRAW_IDLE: Duration = Duration::from_secs(2);

/// Stop waking the window if the compositor keeps a buffer.
const RETRY_MS: [u64; 4] = [100, 200, 400, 800];

struct Surface {
    surface: CFRetained<IOSurfaceRef>,
    /// Pixels per row; alignment may pad beyond the width.
    stride: usize,
    purgeable: bool,
    /// Next attempt to make this surface purgeable.
    purge_at: Option<Instant>,
    /// Presenting another surface must not restart this one's backoff.
    retries: usize,
    /// Frame serial last drawn, or 0 for a new or discarded buffer.
    drawn: u64,
}

impl Surface {
    /// `None` if the system cannot allocate it.
    fn new(width: u32, height: u32) -> Option<Self> {
        let values =
            [width as i32, height as i32, 4, PIXEL_FORMAT_BGRA as i32].map(CFNumber::new_i32);
        // SAFETY: constant strings exported by IOSurface.framework, valid for the whole process.
        let keys: [&CFString; 4] = unsafe {
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfacePixelFormat,
            ]
        };
        let values: [&CFType; 4] = [&values[0], &values[1], &values[2], &values[3]];
        let properties = CFDictionary::from_slices(&keys, &values);
        // SAFETY: `CFString` keys and `CFNumber` values give width, height, element size and
        // pixel format, as `IOSurfaceCreate` requires. The dictionary outlives the call.
        let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }?;
        // Tag as sRGB, or wide-gamut displays oversaturate it.

        // SAFETY: both are framework constant `CFString`s, as `IOSurfaceSetValue` requires.
        unsafe { surface.set_value(kIOSurfaceColorSpace, kCGColorSpaceSRGB) };
        let stride = surface.bytes_per_row() / 4;
        Some(Self {
            surface,
            stride,
            purgeable: false,
            purge_at: None,
            retries: 0,
            drawn: 0,
        })
    }

    /// Returns whether the content was lost, or `None` if the system refused the change.
    fn set_purgeable(&mut self, purgeable: bool) -> Option<bool> {
        if self.purgeable == purgeable {
            return Some(false);
        }
        let state = if purgeable {
            IOSurfacePurgeabilityState::PurgeableVolatile
        } else {
            IOSurfacePurgeabilityState::PurgeableNonVolatile
        };
        let mut old = 0u32;
        // SAFETY: the surface is valid, and `old` points to a `u32` used only during the call.
        if unsafe { self.surface.set_purgeable(state.0, &mut old) } != KERN_SUCCESS {
            return None;
        }
        self.purgeable = purgeable;
        Some(!purgeable && old == IOSurfacePurgeabilityState::PurgeableEmpty.0)
    }

    fn lock(&self) -> bool {
        // SAFETY: the surface is valid and `seed` may be null. The presenter unlocks after paint.
        let status =
            unsafe { self.surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
        status == KERN_SUCCESS
    }

    fn in_use(&self) -> bool {
        self.surface.is_in_use()
    }
}

pub(crate) struct Presenter {
    layer: Retained<CALayer>,
    resize_gate: resize::ResizeGate,
    #[cfg(target_os = "macos")]
    scene: layers::Scene,
    /// Cleared on resize. Idle ones are kept, purgeable, to avoid recreating them.
    surfaces: Vec<Surface>,
    /// Where the search starts next.
    next: usize,
    width: u32,
    height: u32,
    /// The displayed surface, purgeable only while invisible.
    shown: Option<usize>,
    /// The previously displayed surface, preferred next.
    spare: Option<usize>,
    /// How long to keep the spare after presenting a frame.
    spare_idle: Duration,
    /// Release drawing scratch space independently of the presentation buffers.
    scratch_at: Option<Instant>,
    /// Frames drawn, for buffer ages.
    serial: u64,
    /// Surfaces whose content the system reclaimed, since [`Self::take_reclaimed`].
    reclaimed: u32,
}

impl Presenter {
    /// Adds a dedicated sublayer to the window's view.
    ///
    /// # Errors
    ///
    /// Fails off the main thread, for a handle other than `AppKit` or `UIKit`, or without a view
    /// layer.
    pub(crate) fn new(window: &Window) -> Result<Self, String> {
        MainThreadMarker::new().ok_or("must be created on the main thread")?;

        let root: Retained<CALayer> =
            match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
                // SAFETY: `ns_view` is a valid `NSView` of a live window on the main thread, and
                // the `setWantsLayer:` and `layer` signatures match AppKit.
                RawWindowHandle::AppKit(handle) => unsafe {
                    let view: &AnyObject = handle.ns_view.cast().as_ref();
                    let _: () = msg_send![view, setWantsLayer: Bool::YES];
                    let layer: Option<Retained<CALayer>> = msg_send![view, layer];
                    layer.ok_or("the view has no layer")?
                },
                // SAFETY: `ui_view` is a live `UIView` on the main thread; it always has a `layer`.
                RawWindowHandle::UiKit(handle) => unsafe {
                    let view: &AnyObject = handle.ui_view.cast().as_ref();
                    let layer: Option<Retained<CALayer>> = msg_send![view, layer];
                    layer.ok_or("the view has no layer")?
                },
                _ => return Err("an AppKit or UIKit window handle is required".into()),
            };

        let layer = CALayer::new();
        layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        // macOS layers have a bottom-left origin: flip it.
        layer.setGeometryFlipped(cfg!(target_os = "macos"));
        // SAFETY: a constant exported by QuartzCore.
        layer.setContentsGravity(unsafe { kCAGravityTopLeft });
        layer.setOpaque(true);
        root.addSublayer(&layer);

        let mut presenter = Self::with_layer(layer);
        let size = super::surface_size(window);
        presenter.resize(size.width, size.height, window.scale_factor());
        Ok(presenter)
    }

    fn with_layer(layer: Retained<CALayer>) -> Self {
        Self {
            layer,
            #[cfg(target_os = "macos")]
            scene: layers::Scene::default(),
            resize_gate: resize::ResizeGate::default(),
            surfaces: Vec::new(),
            next: 0,
            width: 0,
            height: 0,
            shown: None,
            spare: None,
            spare_idle: DRAW_IDLE,
            scratch_at: None,
            serial: 0,
            reclaimed: 0,
        }
    }

    /// Matches the sublayer to the root; a new size discards the surfaces.
    pub(crate) fn resize(&mut self, width: u32, height: u32, scale: f64) {
        // Disable implicit animations.
        CATransaction::begin();
        CATransaction::setDisableActions(true);

        if let Some(root) = self.layer.superlayer() {
            self.layer.setFrame(CGRect {
                origin: CGPoint::new(0.0, 0.0),
                size: root.bounds().size,
            });
        }

        #[cfg(target_os = "macos")]
        if self.layer.contentsScale() != scale {
            self.scene.valid = false;
        }
        self.layer.setContentsScale(scale);
        CATransaction::commit();

        let size = (width.max(1), height.max(1));

        if size != (self.width, self.height) {
            if cfg!(target_os = "macos") && self.serial != 0 {
                self.resize_gate.changed(Instant::now());
            }
            (self.width, self.height) = size;
            #[cfg(target_os = "macos")]
            {
                self.scene.valid = false;
            }
            self.surfaces.clear();
            self.next = 0;
            (self.shown, self.spare) = (None, None);
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Make the pixels non-volatile before drawing or showing them again. A discarded
    /// surface has no usable buffer age, even if a different surface is drawn next.
    fn pin(&mut self, index: usize) -> Option<bool> {
        let surface = &mut self.surfaces[index];
        let lost = surface.set_purgeable(false)?;
        if lost {
            surface.drawn = 0;
            self.reclaimed += 1;
        }
        Some(lost)
    }

    /// Draws a free surface with `paint` and shows it.
    ///
    /// The second argument of `paint` is the buffer's age, `None` if unknown. Returns `false`
    /// without calling `paint` when no surface is available. Retry at the next refresh.
    ///
    /// # Panics
    ///
    /// Panics if the `IOSurface` base address is not aligned for `u32`, which should not happen.
    pub(crate) fn frame(
        &mut self,
        paint: impl FnOnce(Canvas<'_>, Option<u32>) -> Option<Region>,
    ) -> bool {
        // As with a busy buffer, CPUI retries at the next refresh. The layer
        // keeps its last image and resize() always records the latest size.
        if self.resize_gate.defer(Instant::now) {
            return false;
        }
        let Some(index) = self.acquire() else {
            return false;
        };
        if self.pin(index).is_none() || !self.surfaces[index].lock() {
            // Drop an unusable surface and skip the frame.
            self.surfaces.remove(index);
            let after = |at: Option<usize>| match at {
                Some(k) if k == index => None,
                Some(k) if k > index => Some(k - 1),
                at => at,
            };
            (self.shown, self.spare) = (after(self.shown), after(self.spare));
            self.next = 0;
            return false;
        }

        self.resize_gate.painting(Instant::now);
        let surface = &self.surfaces[index];
        let drawn = surface.drawn;
        let age = (drawn != 0).then(|| (self.serial + 1 - drawn) as u32);
        let len = surface.stride * self.height as usize;
        let base = surface.surface.base_address().as_ptr().cast::<u32>();
        assert!(
            base.is_aligned(),
            "the IOSurface base address is not aligned for `u32`"
        );
        // SAFETY: the surface is locked, so the base is valid, and aligned as asserted. `len` comes
        // from its row bytes and height, within the mapping. `paint` accepts any lifetime, so it
        // cannot keep the slice past the unlock.
        let px = unsafe { std::slice::from_raw_parts_mut(base, len) };
        let _ = paint(
            Canvas::new(
                px,
                self.width as usize,
                self.height as usize,
                surface.stride,
            ),
            age,
        );

        let surface = &surface.surface;
        // SAFETY: locked above, not yet unlocked; `seed` may be null.
        unsafe { surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        #[cfg(target_os = "macos")]
        {
            self.scene.clear();
            self.layer.setGeometryFlipped(true);
        }
        // Setting the same `contents` object does not refresh, so clear it first.
        // SAFETY: `IOSurfaceRef` is toll-free bridged to `IOSurface`, which `CALayer` accepts, and
        // `surface` is alive here.
        unsafe {
            let contents: &AnyObject = &*CFRetained::as_ptr(surface).as_ptr().cast::<AnyObject>();
            if self.shown == Some(index) {
                self.layer.setContents(None);
            }
            self.layer.setContents(Some(contents));
        }
        CATransaction::commit();
        self.presented(index, Instant::now());
        true
    }

    /// Keep the backoff of any buffer that the compositor still holds.
    fn presented(&mut self, index: usize, now: Instant) {
        self.serial += 1;
        self.surfaces[index].drawn = self.serial;
        self.surfaces[index].retries = 0;
        // Repainting the same surface leaves the previous spare in place.
        if self.shown != Some(index) {
            self.spare = self.shown.replace(index);
        }
        self.scratch_at = Some(now + DRAW_IDLE);
        for (k, surface) in self.surfaces.iter_mut().enumerate() {
            if surface.retries != 0 {
                continue;
            }
            surface.purge_at = if k == index || surface.purgeable {
                None
            } else if Some(k) == self.spare {
                now.checked_add(self.spare_idle)
            } else {
                Some(now + PURGEABLE_IDLE)
            };
        }
    }

    /// Picks a surface, creating or waiting for one; `None` if none can be had.
    fn acquire(&mut self) -> Option<usize> {
        let index = if let Some(index) = self.free_surface() {
            index
        } else if self.surfaces.len() < MAX_SURFACES
            && let Some(surface) = Surface::new(self.width, self.height)
        {
            self.surfaces.push(surface);
            self.surfaces.len() - 1
        } else if self.surfaces.is_empty() {
            return None;
        } else {
            // Allocation can fail. Give the compositor a chance to release a buffer.
            let deadline = Instant::now() + SURFACE_WAIT;
            loop {
                std::thread::sleep(Duration::from_micros(100));
                if let Some(index) = self.free_surface() {
                    break index;
                }
                if Instant::now() >= deadline {
                    return None;
                }
            }
        };
        self.next = (index + 1) % self.surfaces.len();
        Some(index)
    }

    /// Try the spare first, querying each `IOSurface` at most once per pass.
    fn free_surface(&self) -> Option<usize> {
        let count = self.surfaces.len();
        let others = (0..count).map(|k| (self.next + k) % count).filter(|&k| Some(k) != self.spare);
        self.spare.into_iter().chain(others).find(|&k| !self.surfaces[k].in_use())
    }

    /// Going to the background marks idle surfaces purgeable at once.
    pub(crate) fn set_foreground(&mut self, foreground: bool) {
        if !foreground {
            self.purge_idle(Instant::now(), true);
        }
    }

    /// While invisible, idle surfaces are purgeable, and the displayed one too once the window is
    /// off screen; redraw once visible. Returns whether its content was lost.
    pub(crate) fn set_occluded(&mut self, occluded: bool, window: &Window) -> bool {
        if occluded {
            // The renderer already released its scratch space.
            self.scratch_at = None;
            self.purge_idle(Instant::now(), true);
        }
        // A window that is covered or on another desktop, unlike a minimized or hidden one, is
        // visible to macOS: Mission Control shows its layer as it is, without asking for a frame.
        let Some(index) = self.shown else {
            return false;
        };
        if occluded && !(cfg!(target_os = "macos") && window.is_visible() == Some(true)) {
            let _ = self.surfaces[index].set_purgeable(true);
            return false;
        }
        // An unsuccessful restore also requires a redraw.
        self.pin(index).unwrap_or(true)
    }

    /// Returns and resets the count of surfaces whose content the system reclaimed.
    pub(crate) fn take_reclaimed(&mut self) -> u32 {
        std::mem::take(&mut self.reclaimed)
    }

    /// Shows the alpha of the frames, which are premultiplied, or covers what is behind the
    /// layer; returns `transparent`. The window shows through only if it is not opaque either.
    pub(crate) fn set_transparent(&mut self, transparent: bool) -> bool {
        self.layer.setOpaque(!transparent);
        transparent
    }

    /// Nothing to do: the layer keeps showing its surface whatever the window's state.
    pub(crate) fn restore(&mut self) {}

    /// Whether the last frame is still shown, so an unchanged one can be skipped.
    pub(crate) fn retains(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.scene.valid {
            return true;
        }
        self.shown.is_some()
    }

    pub(crate) fn set_spare_surface_idle_timeout(&mut self, timeout: Option<Duration>) {
        self.spare_idle = timeout.unwrap_or(DRAW_IDLE).max(PURGEABLE_IDLE);
    }

    /// Earliest deadline, including any retries after the compositor kept a surface.
    pub(crate) fn purgeable_at(&self) -> Option<Instant> {
        self.surfaces.iter().filter_map(|s| s.purge_at).chain(self.scratch_at).min()
    }

    /// Returns whether the renderer's drawing buffers are also due for release.
    pub(crate) fn make_idle_purgeable(&mut self, now: Instant) -> bool {
        self.purge_idle(now, false);
        self.scratch_at.take_if(|at| now >= *at).is_some()
    }

    /// Losing focus or leaving the screen skips the wait, never the compositor check.
    fn purge_idle(&mut self, now: Instant, immediate: bool) {
        for (k, surface) in self.surfaces.iter_mut().enumerate() {
            if Some(k) == self.shown || surface.purgeable {
                continue;
            }
            // Once retries run out, check again only on other idle work or a focus change.
            if immediate {
                surface.retries = 0;
            } else if surface.purge_at.map_or(surface.retries == 0, |at| now < at) {
                continue;
            }
            surface.purge_at = None;
            if !surface.in_use() && surface.set_purgeable(true).is_some() {
                surface.retries = 0;
            } else if let Some(&ms) = RETRY_MS.get(surface.retries) {
                surface.purge_at = Some(now + Duration::from_millis(ms));
                surface.retries += 1;
            }
        }
    }
}

impl Drop for Presenter {
    /// Release the last image even if Core Animation keeps the detached layer alive.
    fn drop(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        #[cfg(target_os = "macos")]
        self.scene.clear();
        // SAFETY: This is our own layer on its creating thread. Nil clears its contents.
        unsafe { self.layer.setContents(None) };
        self.layer.removeFromSuperlayer();
        CATransaction::commit();
    }
}

#[cfg(test)]
mod tests;
