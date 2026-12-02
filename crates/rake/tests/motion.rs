//! Covers: the public motion facade, render-free frames, interruption and reduced motion.
//! Real: Rake's patched GPUI presentation layers. Doubles: GPUI TestPlatform.
//! Requires: motion and view-test-support; no native display or GPU.

#![cfg(all(
    feature = "motion",
    feature = "view-test-support",
    not(feature = "gpui-fast"),
    not(target_family = "wasm")
))]

use rake::gpui::{self, prelude::*};
use rake::motion::{self, Spring, Target};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const CARD: &str = "card";

struct Card {
    renders: Rc<Cell<usize>>,
}

impl Render for Card {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);

        motion::layer(CARD, gpui::div().size(gpui::px(40.)).bg(gpui::black()))
    }
}

fn mount(cx: &mut gpui::TestAppContext) -> (Rc<Cell<usize>>, &mut gpui::VisualTestContext) {
    let renders = Rc::new(Cell::new(0));
    let view_renders = renders.clone();
    let (_, cx) = cx.add_window_view(|_, _| Card {
        renders: view_renders,
    });

    cx.run_until_parked();
    (renders, cx)
}

fn right(distance: f32) -> Target {
    Target::offset(gpui::px(distance), gpui::px(0.))
}

/// Advances the test clock and delivers one frame. Inactive test windows are throttled, so the
/// request asks for a presented frame.
fn frame(cx: &mut gpui::VisualTestContext, elapsed: Duration) {
    cx.executor().advance_clock(elapsed);
    cx.simulate_frame_request(gpui::RequestFrameOptions {
        require_presentation: true,
        ..gpui::RequestFrameOptions::default()
    });
}

fn animating(cx: &mut gpui::VisualTestContext) -> bool {
    cx.update(|window, cx| motion::is_animating(CARD, window, cx))
}

fn shown(cx: &mut gpui::VisualTestContext) -> Target {
    cx.update(|window, _| motion::value(CARD, window))
}

#[gpui::test]
fn animation_frames_do_not_render_the_view(cx: &mut gpui::TestAppContext) {
    let (renders, cx) = mount(cx);
    let renders_before = renders.get();

    cx.update(|window, cx| motion::animate(CARD, right(120.), Spring::SMOOTH, window, cx));

    let mut last = shown(cx).x();

    for _ in 0..4 {
        frame(cx, Duration::from_millis(16));

        let x = shown(cx).x();

        assert!(x > last);
        last = x;
    }

    assert_eq!(renders.get(), renders_before);
    assert!(animating(cx));
}

#[gpui::test]
fn an_interrupted_layer_keeps_its_momentum(cx: &mut gpui::TestAppContext) {
    let (_, cx) = mount(cx);

    cx.update(|window, cx| motion::animate(CARD, right(100.), Spring::SMOOTH, window, cx));
    frame(cx, Duration::from_millis(50));

    let before = shown(cx).x();

    cx.update(|window, cx| motion::animate(CARD, Target::REST, Spring::SMOOTH, window, cx));
    frame(cx, Duration::from_millis(1));

    assert!(shown(cx).x() > before);
}

#[gpui::test]
fn a_layer_settles_at_its_target(cx: &mut gpui::TestAppContext) {
    let (_, cx) = mount(cx);
    let target = right(64.).with_opacity(0.5);

    cx.update(|window, cx| motion::animate(CARD, target, Spring::BOUNCY, window, cx));
    frame(cx, Duration::from_secs(10));

    assert!(!animating(cx));
    assert_eq!(shown(cx), target);

    // A settled layer schedules no further frames.
    frame(cx, Duration::from_millis(16));
    assert_eq!(shown(cx), target);
}

#[gpui::test]
fn jump_cancels_a_running_spring(cx: &mut gpui::TestAppContext) {
    let (_, cx) = mount(cx);
    let target = right(24.);

    cx.update(|window, cx| {
        motion::animate(CARD, right(200.), Spring::SNAPPY, window, cx);
        motion::jump(CARD, target, window, cx);
    });
    frame(cx, Duration::from_millis(16));

    assert!(!animating(cx));
    assert_eq!(shown(cx), target);
}

#[gpui::test]
fn reduced_motion_moves_immediately(cx: &mut gpui::TestAppContext) {
    let (_, cx) = mount(cx);
    let target = right(32.);

    cx.update(|window, cx| {
        cx.set_reduce_motion(true);
        motion::animate(CARD, target, Spring::SMOOTH, window, cx);
    });

    assert!(!animating(cx));
    assert_eq!(shown(cx), target);
}

#[gpui::test]
fn invalid_springs_and_targets_do_not_animate(cx: &mut gpui::TestAppContext) {
    let (_, cx) = mount(cx);

    cx.update(|window, cx| {
        motion::animate(CARD, right(32.), Spring::new(0., 1., 1.), window, cx);
    });

    assert!(!animating(cx));
    assert_eq!(shown(cx), right(32.));

    cx.update(|window, cx| {
        let invalid = Target::offset(gpui::px(f32::NAN), gpui::px(4.)).with_opacity(8.);

        motion::animate(CARD, invalid, Spring::SMOOTH, window, cx);
    });
    frame(cx, Duration::from_secs(10));

    assert_eq!(shown(cx), Target::REST);
}
