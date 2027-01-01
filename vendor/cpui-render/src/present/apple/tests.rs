use super::*;

const DELAY: Duration = Duration::from_millis(200);

fn with_spare(now: Instant) -> Presenter {
    let mut presenter = Presenter::with_layer(CALayer::new());
    presenter.resize(4, 4, 1.0);
    presenter.set_spare_surface_idle_timeout(Some(DELAY));
    presenter.surfaces = (0..2).map(|_| Surface::new(4, 4).unwrap()).collect();
    presenter.presented(0, now);
    presenter.presented(1, now);
    presenter
}

fn discard(surface: &Surface) {
    // SAFETY: the surface is live and unused, and the previous state is optional.
    let status = unsafe {
        surface.surface.set_purgeable(
            IOSurfacePurgeabilityState::PurgeableEmpty.0,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, KERN_SUCCESS);
}

fn expect_full_repaint(mut presenter: Presenter) {
    assert!(presenter.frame(|_, age| {
        assert_eq!(age, None);
        None
    }));
    assert_eq!(presenter.take_reclaimed(), 1);
}

#[test]
fn repainting_the_same_surface_keeps_the_spare_until_its_deadline() {
    let now = Instant::now();
    let mut presenter = with_spare(now);
    let repaint = now + PURGEABLE_IDLE;
    presenter.presented(1, repaint);
    assert_eq!(presenter.purgeable_at(), Some(repaint + DELAY));
    assert!(!presenter.make_idle_purgeable(repaint + DELAY));
    assert!(presenter.surfaces[0].purgeable);
    assert!(!presenter.surfaces[1].purgeable);

    discard(&presenter.surfaces[0]);
    expect_full_repaint(presenter);
}

#[test]
fn a_discarded_window_image_has_no_age_when_reused_as_the_spare() {
    let now = Instant::now();
    let mut presenter = with_spare(now);
    presenter.surfaces[1].set_purgeable(true).unwrap();
    discard(&presenter.surfaces[1]);
    // On becoming visible we pin the old image, then draw the first frame elsewhere.
    assert_eq!(presenter.pin(1), Some(true));
    presenter.presented(0, now);
    expect_full_repaint(presenter);
}

#[test]
fn other_frames_do_not_restart_retries_for_a_busy_surface() {
    let mut frame = Instant::now();
    let mut presenter = with_spare(frame);
    presenter.surfaces[0].surface.increment_use_count();
    presenter.surfaces.push(Surface::new(4, 4).unwrap());

    // The two free buffers alternate at 2 Hz while the compositor keeps the first.
    for index in [2, 1, 2, 1] {
        frame += Duration::from_millis(500);
        while let Some(at) = presenter.purgeable_at().filter(|&at| at <= frame) {
            assert!(!presenter.make_idle_purgeable(at));
            assert!(presenter.purgeable_at().is_some_and(|next| next > at));
        }
        presenter.pin(index).unwrap();
        presenter.presented(index, frame);
    }
    assert_eq!(presenter.purgeable_at(), Some(frame + DELAY));
    assert!(!presenter.make_idle_purgeable(frame + DELAY));
    assert!(!presenter.surfaces[0].purgeable);
    assert!(presenter.surfaces[2].purgeable);

    // No separate wake for the busy surface. Other idle work can finish reclaiming it.
    presenter.surfaces[0].surface.decrement_use_count();
    let idle = frame + DRAW_IDLE;
    assert_eq!(presenter.purgeable_at(), Some(idle));
    assert!(presenter.make_idle_purgeable(idle));
    assert!(presenter.surfaces[0].purgeable);
    assert_eq!(presenter.purgeable_at(), None);
}

#[test]
fn a_detached_layer_does_not_keep_the_last_frame() {
    let root = CALayer::new();
    let layer = CALayer::new();
    root.addSublayer(&layer);
    let mut presenter = Presenter::with_layer(layer.clone());
    presenter.resize(4, 4, 1.0);
    assert!(presenter.frame(|_, _| None));
    // SAFETY: The layer and its contents are read on the thread that created them.
    assert!(unsafe { layer.contents() }.is_some());

    drop(presenter);
    assert!(layer.superlayer().is_none());
    // SAFETY: We still own the layer on the same thread.
    assert!(unsafe { layer.contents() }.is_none());
}
