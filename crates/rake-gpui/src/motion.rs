//! Springs that move and fade painted content without rendering views.
//!
//! Requires the `motion` feature and Rake's patched `gpui-pre`. See `docs/motion.md`.
//!
//! ```no_run
//! use rake::gpui::{self, IntoElement, Styled};
//! use rake::motion::{self, Spring, Target};
//!
//! fn panel() -> impl IntoElement {
//!     motion::layer("panel", gpui::div().size(gpui::px(120.)))
//! }
//!
//! fn slide_away(window: &mut gpui::Window, cx: &mut gpui::App) {
//!     let target = Target::offset(gpui::px(240.), gpui::px(0.)).with_opacity(0.0);
//!
//!     motion::animate("panel", target, Spring::SMOOTH, window, cx);
//! }
//! ```
//!
//! GPUI's presentation layers present the last painted scene with each layer's offset and
//! opacity. This module owns the springs: it steps them from next-frame callbacks, which request
//! frames without rendering views, and hands each value to the window.

use crate::gpui::{
    App, ElementId, Global, IntoElement, Pixels, PresentationLayer, PresentationTransform,
    SpringConfig, SpringState, Subscription, Window, WindowId, point, presentation_layer, px,
};
use std::collections::HashMap;
use web_time::Instant;

const OFFSET_EPSILON_PX: f32 = 0.01;
const OPACITY_EPSILON: f32 = 0.001;

/// An element whose painted content can animate without rendering its view.
pub type Layer = PresentationLayer;

/// The visual state of a layer relative to its laid-out position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    x: Pixels,
    y: Pixels,
    opacity: f32,
}

impl Target {
    /// The laid-out position at full opacity.
    pub const REST: Self = Self {
        x: px(0.),
        y: px(0.),
        opacity: 1.,
    };

    /// Creates a fully opaque target offset from the laid-out position.
    pub const fn offset(x: Pixels, y: Pixels) -> Self {
        Self { x, y, opacity: 1. }
    }

    /// Returns this target with `opacity`, which is clamped from `0.0` to `1.0`.
    #[must_use]
    pub const fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    /// Returns the horizontal offset.
    pub const fn x(self) -> Pixels {
        self.x
    }

    /// Returns the vertical offset.
    pub const fn y(self) -> Pixels {
        self.y
    }

    /// Returns the opacity.
    pub const fn opacity(self) -> f32 {
        self.opacity
    }

    fn sanitized(self) -> Self {
        let finite_offset = f32::from(self.x).is_finite() && f32::from(self.y).is_finite();

        Self {
            x: if finite_offset { self.x } else { Self::REST.x },
            y: if finite_offset { self.y } else { Self::REST.y },
            opacity: if self.opacity.is_finite() {
                self.opacity.clamp(0., 1.)
            } else {
                Self::REST.opacity
            },
        }
    }
}

impl Default for Target {
    fn default() -> Self {
        Self::REST
    }
}

impl From<Target> for PresentationTransform {
    fn from(target: Target) -> Self {
        Self {
            offset: point(target.x, target.y),
            opacity: target.opacity,
        }
    }
}

impl From<PresentationTransform> for Target {
    fn from(transform: PresentationTransform) -> Self {
        Self {
            x: transform.offset.x,
            y: transform.offset.y,
            opacity: transform.opacity,
        }
    }
}

/// The physical spring that drives a layer toward its target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring(SpringConfig);

impl Spring {
    /// A quick spring for direct responses to input.
    pub const SNAPPY: Self = Self::new(420., 36., 1.);

    /// A critically damped spring that arrives without overshoot.
    pub const SMOOTH: Self = Self::new(170., 26., 1.);

    /// An underdamped spring that visibly overshoots its target.
    pub const BOUNCY: Self = Self::new(260., 16., 1.);

    /// Creates a spring from its stiffness, damping and mass.
    ///
    /// A layer moves to its target immediately unless all three values are finite and positive.
    pub const fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self(SpringConfig::new(stiffness, damping, mass))
    }

    fn is_valid(self) -> bool {
        let config = self.0;

        [config.stiffness, config.damping, config.mass]
            .iter()
            .all(|value| value.is_finite() && *value > 0.)
    }
}

impl Default for Spring {
    fn default() -> Self {
        Self::SMOOTH
    }
}

#[derive(Clone, Copy)]
struct Track {
    spring: SpringConfig,
    target: Target,
    x: SpringState,
    y: SpringState,
    opacity: SpringState,
}

impl Track {
    fn at(value: Target, spring: SpringConfig) -> Self {
        let rest = |position: f32| SpringState {
            position,
            velocity: 0.,
        };

        Self {
            spring,
            target: value,
            x: rest(value.x.into()),
            y: rest(value.y.into()),
            opacity: rest(value.opacity),
        }
    }

    fn value(&self) -> Target {
        Target {
            x: px(self.x.position),
            y: px(self.y.position),
            opacity: self.opacity.position.clamp(0., 1.),
        }
    }

    /// Steps the spring and returns whether it has settled at its target.
    fn advance(&mut self, delta_seconds: f32) -> bool {
        let spring = self.spring;
        let target_x = f32::from(self.target.x);
        let target_y = f32::from(self.target.y);

        self.x = spring.step(self.x, target_x, delta_seconds);
        self.y = spring.step(self.y, target_y, delta_seconds);
        self.opacity = spring.step(self.opacity, self.target.opacity, delta_seconds);

        let settled = spring.is_settled(self.x, target_x, OFFSET_EPSILON_PX)
            && spring.is_settled(self.y, target_y, OFFSET_EPSILON_PX)
            && spring.is_settled(self.opacity, self.target.opacity, OPACITY_EPSILON);

        if settled {
            *self = Self::at(self.target, spring);
        }

        settled
    }
}

#[derive(Default)]
struct WindowTracks {
    tracks: HashMap<ElementId, Track>,
    last_tick: Option<Instant>,
}

/// Running springs, keyed by window. Settled layers keep their value in GPUI only.
struct Motion {
    windows: HashMap<WindowId, WindowTracks>,
    _window_closed: Subscription,
}

impl Global for Motion {}

fn motion(cx: &mut App) -> &mut Motion {
    if !cx.has_global::<Motion>() {
        let window_closed = cx.on_window_closed(|cx, window| {
            cx.global_mut::<Motion>().windows.remove(&window);
        });

        cx.set_global(Motion {
            windows: HashMap::new(),
            _window_closed: window_closed,
        });
    }

    cx.global_mut::<Motion>()
}

/// Wraps `child` in a layer identified by `id`, which must be unique within its window.
pub fn layer(id: impl Into<ElementId>, child: impl IntoElement) -> Layer {
    presentation_layer(id, child)
}

/// Springs a layer toward `target`, carrying its velocity across interruptions.
///
/// The layer moves immediately when the application has reduced motion enabled.
pub fn animate(
    id: impl Into<ElementId>,
    target: Target,
    spring: Spring,
    window: &mut Window,
    cx: &mut App,
) {
    if cx.reduce_motion() || !spring.is_valid() {
        jump(id, target, window, cx);
        return;
    }

    let id = id.into();
    let shown = value(id.clone(), window);
    let now = cx.background_executor().now();
    let tracks = motion(cx)
        .windows
        .entry(window.window_handle().window_id())
        .or_default();
    let idle = tracks.tracks.is_empty();
    let track = tracks
        .tracks
        .entry(id)
        .or_insert_with(|| Track::at(shown, spring.0));

    track.spring = spring.0;
    track.target = target.sanitized();

    if idle {
        tracks.last_tick = Some(now);
        window.on_next_frame(tick);
    }
}

/// Moves a layer to `target` immediately, cancelling any running spring.
pub fn jump(id: impl Into<ElementId>, target: Target, window: &mut Window, cx: &mut App) {
    let id = id.into();

    if let Some(tracks) = motion(cx)
        .windows
        .get_mut(&window.window_handle().window_id())
    {
        tracks.tracks.remove(&id);
    }

    window.set_presentation_transform(id, target.into());
}

/// Returns the state a layer currently shows.
pub fn value(id: impl Into<ElementId>, window: &Window) -> Target {
    window.presentation_transform(id).into()
}

/// Returns whether a layer's spring is still moving.
pub fn is_animating(id: impl Into<ElementId>, window: &Window, cx: &App) -> bool {
    let id = id.into();

    cx.try_global::<Motion>()
        .and_then(|motion| motion.windows.get(&window.window_handle().window_id()))
        .is_some_and(|tracks| tracks.tracks.contains_key(&id))
}

/// Steps every running spring in `window` and presents the new values.
fn tick(window: &mut Window, cx: &mut App) {
    let now = cx.background_executor().now();
    let window_id = window.window_handle().window_id();
    let Some(tracks) = motion(cx).windows.get_mut(&window_id) else {
        return;
    };
    let last_tick = tracks.last_tick.replace(now).unwrap_or(now);
    let delta_seconds = now.saturating_duration_since(last_tick).as_secs_f32();
    let mut values = Vec::with_capacity(tracks.tracks.len());

    tracks.tracks.retain(|id, track| {
        let settled = track.advance(delta_seconds);

        values.push((id.clone(), track.value()));
        !settled
    });

    let running = !tracks.tracks.is_empty();

    for (id, value) in values {
        window.set_presentation_transform(id, value.into());
    }

    if running {
        window.on_next_frame(tick);
    }
}
