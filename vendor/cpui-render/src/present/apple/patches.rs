// Pulse: encode one opaque band as a one-pixel-wide background and the
// rectangles needed to reconstruct all pixels that differ from it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Patch {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

pub(super) fn decompose(
    pixels: &[u32],
    width: usize,
    background: &mut Vec<u32>,
    patches: &mut Vec<Patch>,
    extents: &mut Vec<(usize, usize)>,
) {
    const GROUP: usize = 8;
    let height = pixels.len() / width;
    extents.clear();
    extents.resize(width.div_ceil(GROUP), (height, 0));
    background.clear();
    patches.clear();
    for (y, row) in pixels.chunks_exact(width).enumerate() {
        // A majority sample only affects compression. Even a completely
        // wrong guess leaves the foreground exact.
        let mut sample = [row[width / 6], row[width / 2], row[width * 5 / 6]];
        sample.sort_unstable();
        let bg = sample[1];
        background.push(bg);
        // Fixed-size comparisons avoid a short memcmp for every group.
        let (blocks, tail) = row.as_chunks::<GROUP>();
        for (block, (top, bottom)) in blocks.iter().zip(extents.iter_mut()) {
            if *block != [bg; GROUP] {
                *top = (*top).min(y);
                *bottom = y + 1;
            }
        }
        if tail.iter().any(|color| *color != bg) {
            let (top, bottom) = &mut extents[blocks.len()];
            *top = (*top).min(y);
            *bottom = y + 1;
        }
    }
    for (i, &(top, bottom)) in extents.iter().enumerate() {
        if bottom == 0 {
            continue;
        }
        let x = i * GROUP;
        let end = (x + GROUP).min(width);
        if let Some(last) = patches.last_mut()
            && x <= last.x + last.width + 24
            && x - last.x < 384
        {
            let edge = (last.y + last.height).max(bottom);
            last.width = end - last.x;
            last.y = last.y.min(top);
            last.height = edge - last.y;
        } else {
            patches.push(Patch {
                x,
                y: top,
                width: end - x,
                height: bottom - top,
            });
        }
    }
}
