//! Tests of `region`.

use super::*;

fn r(x: i32, y: i32, w: i32, h: i32) -> IRect {
    IRect::new(x, y, w, h)
}

/// Every changed pixel must be drawn once, even when rectangles overlap or the slots fill.
fn damage(inputs: &[IRect]) -> Region {
    let mut region = Region::EMPTY;
    for &rect in inputs {
        region.add(rect);
    }
    for &rect in inputs {
        let covered: i64 = region.iter().map(|&r| area(rect.intersect(r))).sum();
        assert_eq!(covered, area(rect));
    }
    region
}

#[test]
fn overlapping_edges_only_repaint_the_border() {
    let region = damage(&[
        r(0, 0, 4096, 2),
        r(0, 0, 2, 2304),
        r(0, 2302, 4096, 2),
        r(4094, 0, 2, 2304),
    ]);
    assert_eq!(region.area(), 4096 * 2304 - 4092 * 2300);
}

#[test]
fn compacting_accounts_for_a_tall_strip_between_two_squares() {
    // The first two squares are closest, but their bounds would swallow the strip.
    let mut inputs = vec![r(0, 0, 100, 100), r(300, 0, 100, 100), r(150, 0, 100, 2048)];
    for i in 3..=MAX {
        inputs.push(r(800 + (i as i32 - 3) * 500, 0, 100, 100));
    }
    let region = damage(&inputs);
    assert_eq!(
        region.area(),
        100 * 2048 + MAX as i64 * 100 * 100 + 400 * 100
    );
}

#[test]
fn nearby_changes_can_share_a_pass_without_covering_the_whole_scene() {
    let region = damage(&[
        r(0, 0, 10, 10),
        r(500, 0, 10, 10),
        r(0, 500, 10, 10),
        r(12, 0, 10, 10),
    ]);
    assert_eq!(region.iter().count(), 3);
    assert_eq!(region.area(), 420);
}
