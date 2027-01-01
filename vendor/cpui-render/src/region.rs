//! Disjoint damage rectangles in physical pixels. Split overlaps so a pixel is never drawn
//! twice. Keep a small number of paint calls unless joining would waste a large area.

use crate::draw::canvas::IRect;

/// Keep the usual three paint passes for nearby changes. Reserve extra slots for
/// sparse changes such as the edges of a selection.
const TARGET: usize = 3;
/// Upper bound on extra pixels worth filling to save one traversal of the scene.
/// Only a full region may exceed it.
const MERGE_PIXELS: i64 = 32 * 1024;
pub(crate) const MAX: usize = 16;

#[derive(Clone, Copy)]
pub(crate) struct Region {
    rects: [IRect; MAX],
    count: usize,
}

impl Region {
    pub(crate) const EMPTY: Region = Region {
        rects: [IRect {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        }; MAX],
        count: 0,
    };

    fn push(&mut self, rect: IRect) {
        self.rects[self.count] = rect;
        self.count += 1;
    }

    pub(crate) fn clear(&mut self) {
        self.count = 0;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Add the parts of `rect` outside a nonempty `cut` contained in it.
    pub(crate) fn add_except(&mut self, rect: IRect, cut: IRect) {
        // Keep the sides between the top and bottom strips. Recheck each strip
        // against the region since adding the previous one may have merged pieces.
        let band = IRect {
            y0: cut.y0,
            y1: cut.y1,
            ..rect
        };
        self.add(IRect { y1: cut.y0, ..rect });
        self.add(IRect { y0: cut.y1, ..rect });
        self.add(IRect { x1: cut.x0, ..band });
        self.add(IRect { x0: cut.x1, ..band });
    }

    pub(crate) fn add(&mut self, rect: IRect) {
        if rect.is_empty() {
            return;
        }
        for i in 0..self.count {
            let old = self.rects[i];
            let cut = rect.intersect(old);
            // Strict gaps only. Touching rectangles may share a complete edge.
            if cut.x0 > cut.x1 || cut.y0 > cut.y1 {
                continue;
            }
            if cut == rect {
                return;
            }
            // A shared edge costs nothing. For dense overlaps, keep one pass if the
            // box spends no more pixels on gaps than the two rectangles share.
            let bounds = old.union(rect);
            let gaps = area(bounds) - area(old) - area(rect) + area(cut);
            if gaps <= area(cut).min(MERGE_PIXELS) {
                self.remove(i);
                self.add(bounds);
                return;
            }
            if !cut.is_empty() {
                self.add_except(rect, cut);
                return;
            }
        }
        if self.count >= TARGET && self.compact(rect) {
            return;
        }
        self.push(rect);
    }

    /// Merge the pair that adds the fewest pixels, including any other rectangles
    /// swallowed as its bounds grow. All inputs are disjoint.
    fn compact(&mut self, extra: IRect) -> bool {
        let mut pieces = [extra; MAX + 1];
        pieces[..self.count].copy_from_slice(&self.rects[..self.count]);
        let pieces = &pieces[..=self.count];
        let total = self.area() + area(extra);
        let mut cost_limit = if self.count == MAX {
            i64::MAX
        } else {
            MERGE_PIXELS
        };
        let mut best = None;
        for (i, &a) in pieces.iter().enumerate() {
            for &b in &pieces[..i] {
                let mut bounds = a.union(b);
                // Even absorbing every piece leaves at least bounds minus total to paint.
                while area(bounds) - total < cost_limit {
                    let before = bounds;
                    let mut covered = 0;
                    for &r in pieces {
                        if !r.intersect(bounds).is_empty() {
                            bounds = bounds.union(r);
                            covered += area(r);
                        }
                    }
                    if bounds == before {
                        let cost = area(bounds) - covered;
                        if cost < cost_limit {
                            cost_limit = cost;
                            best = Some(bounds);
                        }
                        break;
                    }
                }
            }
        }

        let Some(bounds) = best else { return false };
        self.clear();
        for &r in pieces {
            if r.intersect(bounds).is_empty() {
                self.push(r);
            }
        }
        self.add(bounds);
        true
    }

    pub(crate) fn merge(&mut self, other: &Region) {
        if self.is_empty() {
            // The source is already disjoint. Copy only the occupied slots.
            self.count = other.count;
            self.rects[..self.count].copy_from_slice(&other.rects[..self.count]);
            return;
        }
        for &r in other.iter() {
            self.add(r);
        }
    }

    /// Disjoint rectangles.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &IRect> {
        self.rects[..self.count].iter()
    }

    /// Total area in pixels.
    pub(crate) fn area(&self) -> i64 {
        self.iter().map(|&r| area(r)).sum()
    }

    fn remove(&mut self, i: usize) {
        self.rects.copy_within(i + 1..self.count, i);
        self.count -= 1;
    }
}

fn area(r: IRect) -> i64 {
    r.pixels() as i64
}

#[cfg(test)]
mod tests;
