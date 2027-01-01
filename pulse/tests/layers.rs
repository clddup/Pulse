// Round-trip the exact compressor used by the window presenter.
#[path = "../../vendor/cpui-render/src/present/apple/patches.rs"]
mod patches;

#[test]
fn opaque_bands_preserve_every_pixel_including_partial_groups_and_last_rows() {
    let mut extents = Vec::new();
    let (mut bg, mut rects) = (Vec::new(), Vec::new());
    for (w, h) in [(1, 1), (7, 33), (9, 1), (383, 104), (2304, 104), (2305, 17)] {
        for pattern in 0..4 {
            let src: Vec<u32> = (0..w * h)
                .map(|i| {
                    let (x, y) = (i % w, i / w);
                    let base = 0xff000000 | (y as u32);
                    match pattern {
                        0 => base,
                        1 if x % 49 == 0 && y % 7 == 0 => 0xffffffff,
                        2 if x == w - 1 || y == h - 1 => 0xff005522,
                        3 => base | ((i as u32).wrapping_mul(1234567)),
                        _ => base,
                    }
                })
                .collect();
            patches::decompose(&src, w, &mut bg, &mut rects, &mut extents);
            assert_eq!(bg.len(), h);
            if pattern == 0 {
                assert!(rects.is_empty());
            }
            let mut restored: Vec<_> = bg.iter().flat_map(|c| std::iter::repeat_n(*c, w)).collect();
            for r in &rects {
                assert!(r.x + r.width <= w && r.y + r.height <= h);
                for y in r.y..r.y + r.height {
                    let first = y * w + r.x;
                    let range = first..first + r.width;
                    restored[range.clone()].copy_from_slice(&src[range]);
                }
            }
            assert_eq!(src, restored);
        }
    }
}
