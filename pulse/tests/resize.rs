// Exercise the actual gate used by our macOS renderer with a deterministic clock.
#[path = "../../vendor/cpui-render/src/present/apple/resize.rs"]
mod resize;

use resize::ResizeGate;
use std::time::{Duration, Instant};

#[test]
fn fixed_size_frames_and_other_windows_are_not_throttled() {
    let mut main = ResizeGate::default();
    let t = Instant::now();
    assert!(!main.defer(|| unreachable!()));
    main.painting(|| unreachable!());
    main.changed(t);
    assert!(!main.defer(|| t));
    main.painting(|| t);
    assert!(!main.defer(|| unreachable!()));
    main.painting(|| unreachable!());
    main.changed(t);
    assert!(main.defer(|| t));
    let mut inspector = ResizeGate::default();
    inspector.changed(t);
    assert!(!inspector.defer(|| t));
}

#[test]
fn continuous_resize_does_not_postpone_the_next_frame_or_lose_the_last() {
    let mut gate = ResizeGate::default();
    let t = Instant::now();
    gate.changed(t);
    gate.painting(|| t);
    for millis in 1..16 {
        gate.changed(t + Duration::from_millis(millis));
        assert!(gate.defer(|| t + Duration::from_millis(millis)));
    }
    // The last size still paints without another resize event. A busy
    // surface before painting must not reset the interval.
    assert!(!gate.defer(|| t + Duration::from_millis(16)));
    assert!(!gate.defer(|| t + Duration::from_millis(17)));
    gate.painting(|| t + Duration::from_millis(17));
    assert!(!gate.defer(|| unreachable!()));
    gate.changed(t + Duration::from_millis(20));
    assert!(gate.defer(|| t + Duration::from_millis(32)));
    assert!(!gate.defer(|| t + Duration::from_millis(33)));
}

#[test]
fn ordinary_drags_bypass_the_gate_even_after_a_burst() {
    let mut gate = ResizeGate::default();
    let t = Instant::now();
    gate.changed(t);
    gate.painting(|| t);
    gate.changed(t + Duration::from_millis(2));
    assert!(gate.defer(|| t + Duration::from_millis(2)));
    for millis in [13, 29, 45] {
        let now = t + Duration::from_millis(millis);
        gate.changed(now);
        assert!(!gate.defer(|| unreachable!()));
        gate.painting(|| now);
    }
}
