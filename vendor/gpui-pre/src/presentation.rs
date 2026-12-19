//! Layers whose painted content can move and fade without rendering views.
//!
//! A view states where content belongs through normal layout. A presentation layer then shows that
//! content at a visual offset and opacity, set by [`Window::set_presentation_transform`]. Changing a
//! transform presents the last painted scene again and skips render, layout, prepaint and paint.
//! Callers drive animation themselves, typically from [`Window::on_next_frame`], which requests a
//! frame without dirtying the window.
//!
//! Hit testing stays at the laid-out position, and fading applies to each primitive rather than to
//! a flattened group.

use crate::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Point, ScaledPixels, Scene, ScenePresentationTransform, Window, point, px,
};
use collections::FxHashMap;

/// The visual change a presentation layer applies relative to its laid-out position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentationTransform {
    /// The visual offset from the layer's laid-out position.
    pub offset: Point<Pixels>,
    /// The layer's opacity from `0.0` to `1.0`.
    pub opacity: f32,
}

impl PresentationTransform {
    /// The laid-out position at full opacity.
    pub const IDENTITY: Self = Self {
        offset: Point {
            x: px(0.0),
            y: px(0.0),
        },
        opacity: 1.0,
    };

    fn sanitized(self) -> Self {
        let finite_offset =
            f32::from(self.offset.x).is_finite() && f32::from(self.offset.y).is_finite();

        Self {
            offset: if finite_offset {
                self.offset
            } else {
                Self::IDENTITY.offset
            },
            opacity: if self.opacity.is_finite() {
                self.opacity.clamp(0.0, 1.0)
            } else {
                1.0
            },
        }
    }

    fn scaled(self, scale_factor: f32) -> ScenePresentationTransform {
        // Whole device pixels keep glyphs and their boxes moving together without resampling.
        ScenePresentationTransform {
            offset: point(
                ScaledPixels((f32::from(self.offset.x) * scale_factor).round()),
                ScaledPixels((f32::from(self.offset.y) * scale_factor).round()),
            ),
            opacity: self.opacity,
        }
    }
}

impl Default for PresentationTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Window-owned presentation transforms and the scene composed from them.
#[derive(Default)]
pub(crate) struct PresentationLayers {
    transforms: FxHashMap<ElementId, PresentationTransform>,
    composed: Scene,
}

impl PresentationLayers {
    pub(crate) fn has_transforms(&self) -> bool {
        !self.transforms.is_empty()
    }

    pub(crate) fn compose(&mut self, source: &Scene, scale_factor: f32) -> &Scene {
        let mut composed = std::mem::take(&mut self.composed);
        let transforms = &self.transforms;

        composed.compose_presentation(source, &|id| {
            transforms
                .get(id)
                .copied()
                .unwrap_or_default()
                .scaled(scale_factor)
        });
        self.composed = composed;
        &self.composed
    }
}

impl Window {
    /// Shows a presentation layer with `transform` on the next frame without rendering any view.
    ///
    /// Non-finite offsets reset to the laid-out position, and opacity is clamped to `0.0..=1.0`.
    pub fn set_presentation_transform(
        &mut self,
        id: impl Into<ElementId>,
        transform: PresentationTransform,
    ) {
        let id = id.into();
        let transform = transform.sanitized();
        let changed = if transform == PresentationTransform::IDENTITY {
            self.presentation_layers.transforms.remove(&id).is_some()
        } else {
            self.presentation_layers.transforms.insert(id, transform) != Some(transform)
        };

        if changed {
            self.needs_present.set(true);
            self.platform_window.schedule_frame();
            self.invalidator.wake_platform();
        }
    }

    /// Returns the transform a presentation layer currently shows.
    pub fn presentation_transform(&self, id: impl Into<ElementId>) -> PresentationTransform {
        self.presentation_layers
            .transforms
            .get(&id.into())
            .copied()
            .unwrap_or_default()
    }

    /// Returns the scene most recently composed for presentation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn presented_scene_for_test(&self) -> &Scene {
        &self.presentation_layers.composed
    }

    /// Returns the scene most recently painted by views.
    #[cfg(any(test, feature = "test-support"))]
    pub fn rendered_scene_for_test(&self) -> &Scene {
        &self.rendered_frame.scene
    }
}

/// Wraps `child` in a layer that [`Window::set_presentation_transform`] can move and fade.
pub fn presentation_layer(id: impl Into<ElementId>, child: impl IntoElement) -> PresentationLayer {
    PresentationLayer {
        id: id.into(),
        child: Some(child.into_any_element()),
    }
}

/// An element whose painted content can move and fade without rendering its view.
pub struct PresentationLayer {
    id: ElementId,
    child: Option<AnyElement>,
}

impl IntoElement for PresentationLayer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for PresentationLayer {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut child = self
            .child
            .take()
            .expect("a presentation layer requests layout once per frame");

        (child.request_layout(window, cx), child)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let content_mask = window.content_mask().scale(window.scale_factor());

        window
            .next_frame
            .scene
            .push_presentation_layer(self.id.clone(), content_mask);
        child.paint(window, cx);
        window.next_frame.scene.pop_presentation_layer();
    }
}
