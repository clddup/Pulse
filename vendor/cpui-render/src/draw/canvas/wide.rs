//! Span blending loops. Baseline x86-64 lacks 32-bit vector multiplication, so an
//! AVX2 copy is also compiled and picked at runtime.

use super::{Falloff, div255, lerp, lerp_alpha, mix, mix_alpha, mix_channels};

/// Defines a span function in both builds.
macro_rules! wide {
    ($(#[$doc:meta])* fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        pub(super) fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn body($($arg: $ty),*) $body

            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $ty),*) {
                    body($($arg),*)
                }

                #[allow(unsafe_code)]
                if std::is_x86_feature_detected!("avx2") {
                    // SAFETY: AVX2 support was checked above.
                    return unsafe { avx2($($arg),*) };
                }
            }
            body($($arg),*)
        }
    };
}

wide! {
    /// [`mix`]es `color` at alpha `sa` into every pixel of `row`.
    fn mix_span(row: &mut [u32], color: u32, sa: u32) {
        for p in row {
            *p = mix(*p, color, sa);
        }
    }
}

wide! {
    /// [`mix_alpha`]s `color` at alpha `sa` into every pixel of `row`.
    fn mix_span_alpha(row: &mut [u32], color: u32, sa: u32) {
        for p in row {
            *p = mix_alpha(*p, color, sa);
        }
    }
}

wide! {
    /// [`mix`]es `color` into `row`, whose first pixel is column `x`, as strong as `falloff`
    /// there. No branch on the opacity, to allow vectorizing: alpha 0 changes nothing.
    fn mix_falloff(row: &mut [u32], x: i32, falloff: Falloff, color: u32) {
        for (i, p) in row.iter_mut().enumerate() {
            *p = mix(*p, color, falloff.at(x + i as i32));
        }
    }
}

wide! {
    /// [`mix_alpha`]s `color` into `row` as [`mix_falloff`] [`mix`]es it.
    fn mix_falloff_alpha(row: &mut [u32], x: i32, falloff: Falloff, color: u32) {
        for (i, p) in row.iter_mut().enumerate() {
            *p = mix_alpha(*p, color, falloff.at(x + i as i32));
        }
    }
}

wide! {
    /// Sets each pixel of `out` to the matching pixel of `src` moved toward `color` by weight `a`;
    /// see [`lerp`].
    fn lerp_to_color(out: &mut [u32], src: &[u32], color: u32, a: u32) {
        for (p, &s) in out.iter_mut().zip(src) {
            *p = lerp(s, color, a);
        }
    }
}

wide! {
    /// Sets each pixel of `out` to `first` moved toward `second` by weight `a`.
    fn lerp_rows(out: &mut [u32], first: &[u32], second: &[u32], a: u32) {
        for ((p, &f), &s) in out.iter_mut().zip(first).zip(second) {
            *p = lerp(f, s, a);
        }
    }
}

wide! {
    /// Moves each pixel of `row` toward the matching pixel of `top` by weight `a`.
    fn lerp_onto(row: &mut [u32], top: &[u32], a: u32) {
        for (p, &t) in row.iter_mut().zip(top) {
            *p = lerp(*p, t, a);
        }
    }
}

wide! {
    /// Mixes `first` and `second` by their `weights`, then moves `row` toward the result by `a`.
    fn lerp_pairs_onto(
        row: &mut [u32],
        first: &[u32],
        second: &[u32],
        weights: &[u32],
        a: u32,
    ) {
        for (((p, &f), &s), &w) in row.iter_mut().zip(first).zip(second).zip(weights) {
            *p = lerp(*p, lerp(f, s, w), a);
        }
    }
}

wide! {
    /// As [`lerp_to_color`], with the alpha channel: `color` becomes opaque.
    fn lerp_to_color_alpha(out: &mut [u32], src: &[u32], color: u32, a: u32) {
        let color = color | 0xff00_0000;
        for (p, &s) in out.iter_mut().zip(src) {
            *p = lerp_alpha(s, color, a);
        }
    }
}

wide! {
    /// As [`lerp_rows`], with the alpha channel.
    fn lerp_rows_alpha(out: &mut [u32], first: &[u32], second: &[u32], a: u32) {
        for ((p, &f), &s) in out.iter_mut().zip(first).zip(second) {
            *p = lerp_alpha(f, s, a);
        }
    }
}

wide! {
    /// As [`lerp_onto`], with the alpha channel.
    fn lerp_onto_alpha(row: &mut [u32], top: &[u32], a: u32) {
        for (p, &t) in row.iter_mut().zip(top) {
            *p = lerp_alpha(*p, t, a);
        }
    }
}

wide! {
    /// Blends an 8-bit mask. Select the opacity and canvas mode outside the pixel loop.
    fn mix_mask(row: &mut [u32], mask: &[u8], color: u32, alpha: bool) {
        assert_eq!(row.len(), mask.len());
        match (alpha, color >> 24 == 255) {
            (false, true) => mask_span::<false, true>(row, mask, color),
            (true, true) => mask_span::<true, true>(row, mask, color),
            (false, false) => mask_span::<false, false>(row, mask, color),
            (true, false) => mask_span::<true, false>(row, mask, color),
        }
    }
}

// Inline into both the baseline and AVX2 loops.
#[inline(always)]
fn mask_span<const ALPHA: bool, const OPAQUE: bool>(row: &mut [u32], mask: &[u8], color: u32) {
    let opacity = color >> 24;
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))]
    let (row, mask) = {
        use std::arch::aarch64::*;

        const LANES: [u8; 16] = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
        let (pixels, tail) = row.as_chunks_mut::<4>();
        let (coverage, rest) = mask.as_chunks::<4>();
        #[allow(unsafe_code)]
        // SAFETY: NEON is enabled and each load/store covers exactly LANES or a
        // full [u32; 4] chunk. These intrinsics do not require 16-byte alignment.
        unsafe {
            let lanes = vld1q_u8(LANES.as_ptr());
            // Alpha is part of the same interpolation, from dst alpha toward 255.
            let src = vreinterpretq_u8_u32(vdupq_n_u32(color | 0xff00_0000));
            let force = vdupq_n_u32(if ALPHA { 0 } else { 0xff00_0000 });
            // Exact div255: round((x + round(x / 256)) / 256), with x <= 255².
            let div = |x| vrshrn_n_u16::<8>(vrsraq_n_u16::<8>(x, x));
            for (p, m) in pixels.iter_mut().zip(coverage) {
                let mut a = vreinterpret_u8_u32(vdup_n_u32(u32::from_le_bytes(*m)));
                if !OPAQUE {
                    a = div(vmull_u8(a, vdup_n_u8(opacity as u8)));
                }
                let a = vqtbl1q_u8(vcombine_u8(a, a), lanes);
                let dst = vreinterpretq_u8_u32(vld1q_u32(p.as_ptr()));
                let inv = vmvnq_u8(a);
                let lo = vmull_u8(vget_low_u8(dst), vget_low_u8(inv));
                let hi = vmull_high_u8(dst, inv);
                let lo = div(vmlal_u8(lo, vget_low_u8(src), vget_low_u8(a)));
                let hi = div(vmlal_high_u8(hi, src, a));
                let out = vreinterpretq_u32_u8(vcombine_u8(lo, hi));
                vst1q_u32(p.as_mut_ptr(), vorrq_u32(out, force));
            }
        }
        (tail, rest)
    };

    for (p, &m) in row.iter_mut().zip(mask) {
        let m = u32::from(m);
        let a = if OPAQUE { m } else { div255(opacity * m) };
        *p = if ALPHA {
            mix_alpha(*p, color, a)
        } else {
            mix(*p, color, a)
        };
    }
}

wide! {
    /// [`mix_channels`] of `color` into `row` by each pixel's 8-bit red, green and blue `mask`
    /// coverage scaled by `opacity`.
    fn mix_subpixel(row: &mut [u32], mask: &[[u8; 3]], color: u32, opacity: u32) {
        for (p, rgb) in row.iter_mut().zip(mask) {
            *p = mix_channels(*p, color, rgb.map(|m| div255(opacity * u32::from(m))));
        }
    }
}

wide! {
    /// Blends an opaque capture row, ignoring each source alpha byte.
    fn mix_bgra_opaque(row: &mut [u32], pixels: &[[u8; 4]], opacity: u32, alpha: bool) {
        for (p, &src) in row.iter_mut().zip(pixels) {
            let color = u32::from_le_bytes(src);
            *p = if alpha { mix_alpha(*p, color, opacity) } else { mix(*p, color, opacity) };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Coverage {
    Clear,
    Opaque,
    Mixed,
}

/// Reduce whole words to let the compiler vectorize the scan, then inspect the alpha lane.
#[inline]
pub(super) fn coverage(pixels: &[[u8; 4]]) -> Coverage {
    let (mut all, mut any) = (u32::MAX, 0);
    for p in pixels {
        let word = u32::from_le_bytes(*p);
        all &= word;
        any |= word;
    }
    if all >> 24 == 255 {
        Coverage::Opaque
    } else if any >> 24 == 0 {
        Coverage::Clear
    } else {
        Coverage::Mixed
    }
}

/// Fuse RGBA to BGRA conversion with the store.
#[inline]
pub(super) fn copy_rgba(row: &mut [u32], pixels: &[[u8; 4]]) {
    for (p, &src) in row.iter_mut().zip(pixels) {
        *p = u32::from_le_bytes(src).swap_bytes().rotate_right(8);
    }
}

wide! {
    /// Draws a straight RGBA span, including rows with transparent margins.
    fn write_rgba(row: &mut [u32], pixels: &[[u8; 4]], opacity: u32, alpha: bool) {
        if alpha {
            rgba_span::<true>(row, pixels, opacity);
        } else {
            rgba_span::<false>(row, pixels, opacity);
        }
    }
}

#[inline(always)]
fn rgba_span<const ALPHA: bool>(row: &mut [u32], pixels: &[[u8; 4]], opacity: u32) {
    // Classify fixed-size groups so a single translucent pixel doesn't force a
    // read and blend of the entire row. Keep the mixed loop branch-free.
    let (dst, tail) = row.as_chunks_mut::<8>();
    let (src, rest) = pixels.as_chunks::<8>();
    for (out, block) in dst.iter_mut().zip(src) {
        match coverage(block) {
            Coverage::Clear => {}
            Coverage::Opaque if opacity == 255 => copy_rgba(out, block),
            _ => mix_rgba::<ALPHA>(out, block, opacity),
        }
    }
    mix_rgba::<ALPHA>(tail, rest, opacity);
}

#[inline(always)]
fn mix_rgba<const ALPHA: bool>(row: &mut [u32], pixels: &[[u8; 4]], opacity: u32) {
    for (p, &[r, g, b, a]) in row.iter_mut().zip(pixels) {
        let color = u32::from_le_bytes([b, g, r, a]);
        let a = if opacity == 255 {
            u32::from(a)
        } else {
            div255(u32::from(a) * opacity)
        };
        *p = if ALPHA {
            mix_alpha(*p, color, a)
        } else {
            mix(*p, color, a)
        };
    }
}

wide! {
    /// As [`lerp_pairs_onto`], with the alpha channel.
    fn lerp_pairs_onto_alpha(
        row: &mut [u32],
        first: &[u32],
        second: &[u32],
        weights: &[u32],
        a: u32,
    ) {
        for (((p, &f), &s), &w) in row.iter_mut().zip(first).zip(second).zip(weights) {
            *p = lerp_alpha(*p, lerp_alpha(f, s, w), a);
        }
    }
}
