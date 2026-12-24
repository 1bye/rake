//! The portable `<input>`: a GPUI Base single-line field bound to a neutral
//! signal, retained like the backend's other reactive nodes.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, Render, RenderOnce,
    SharedString, Subscription, ViewElement, Window, div, prelude::*, px,
};

use rake_reactive::{Cx, Signal};
use rake_ui::input::{Input, InputAccessibility, InputEditorStyle, InputEvent, InputState};

use rake_view_core::portable::{
    ElementKind, EventHandlers, FocusEvent, Setup, StyleProperty, TextInputSpec, TextState,
};

use super::events::{Dispatch, listen};
use super::{Described, GpuiAmbient, GpuiDirectBackend, WeakAmbient, row_revision, scoped_id};
use crate::portable::{apply_focused, apply_style, apply_variants, color};

/// What the latest construction of the markup asked for.
struct Props {
    spec: TextInputSpec,
    value: Signal<String>,
    disabled: Box<dyn FnMut(&mut Cx) -> bool>,
    events: Rc<RefCell<EventHandlers>>,
    /// The value and disabled state of the node's last draw.
    drawn: Option<(String, bool)>,
}

struct InputSlot {
    entity: RefCell<Option<Entity<TextInputNode>>>,
    props: Rc<RefCell<Props>>,
}

struct TextInputNode {
    field: Entity<InputState>,
    ncx: Cx,
    ambient: WeakAmbient,
    props: Rc<RefCell<Props>>,
    text: TextState,
    placeholder: String,
    disabled: bool,
    _events: Subscription,
}

impl TextInputNode {
    fn new(
        ncx: Cx,
        ambient: WeakAmbient,
        props: Rc<RefCell<Props>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (value, placeholder) = {
            let props = props.borrow();

            (props.value.get(&ncx), props.spec.placeholder.clone())
        };

        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder(placeholder.clone());

            field.set_value(value.clone(), window, cx);

            field
        });

        // Not `subscribe_in`: an edit made by a key binding emits while the
        // window is still borrowed, and GPUI drops window-bound deliveries then.
        let events = cx.subscribe(&field, Self::on_field_event);

        // The field may normalise the value, such as by dropping line breaks.
        let text = TextState::new(field.read(cx).value().as_ref());

        Self {
            field,
            ncx,
            ambient,
            props,
            text,
            placeholder,
            disabled: false,
            _events: events,
        }
    }

    fn on_field_event(
        &mut self,
        field: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(ambient) = self.ambient.upgrade() else {
            return;
        };

        let (value, events) = {
            let props = self.props.borrow();

            (props.value, props.events.clone())
        };

        let dispatch = Dispatch::new(events, &self.ncx, &ambient);

        match event {
            InputEvent::Change => {
                let Some(input) = self.text.edit(field.read(cx).value().as_ref()) else {
                    return;
                };

                value.set_if_changed(&self.ncx, input.text.clone());
                dispatch.run(cx, |events, cx| {
                    if let Some(handler) = events.on_input.as_mut() {
                        handler(input, cx);
                    }
                });
            }
            InputEvent::PressEnter { .. } => self.commit(&dispatch, cx),
            InputEvent::Focus => dispatch.run(cx, |events, cx| {
                if let Some(handler) = events.on_focus.as_mut() {
                    handler(FocusEvent::default(), cx);
                }
            }),
            InputEvent::Blur => {
                self.commit(&dispatch, cx);
                dispatch.run(cx, |events, cx| {
                    if let Some(handler) = events.on_blur.as_mut() {
                        handler(FocusEvent::default(), cx);
                    }
                });
            }
        }
    }

    fn commit(&mut self, dispatch: &Dispatch, app: &mut App) {
        let Some(change) = self.text.commit() else {
            return;
        };

        dispatch.run(app, |events, cx| {
            if let Some(handler) = events.on_change.as_mut() {
                handler(change, cx);
            }
        });
    }
}

impl Render for TextInputNode {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ambient) = self.ambient.upgrade() else {
            return gpui::Empty.into_any_element();
        };

        let theme = rake_theme::resolve(&self.ncx);
        let mut props = self.props.borrow_mut();
        let value = props.value.get(&self.ncx);
        let disabled = (props.disabled)(&mut self.ncx);
        let dispatch = Dispatch::new(props.events.clone(), &self.ncx, &ambient);
        let spec = props.spec.clone();

        let described = Described::new(
            Some(ElementKind::TextInput),
            spec.id.as_deref(),
            spec.class.as_deref(),
            &spec.style,
            props.events.borrow().names(),
            &spec.location,
        );

        props.drawn = Some((value.clone(), disabled));
        drop(props);

        let placeholder_changed = self.placeholder != spec.placeholder;

        if placeholder_changed {
            self.placeholder.clone_from(&spec.placeholder);
        }

        self.disabled = disabled;

        // The field paints its own glyphs, so the text color cannot cascade.
        let authored = spec
            .style
            .items
            .iter()
            .rev()
            .find_map(|item| match item.property {
                StyleProperty::Foreground(value) => Some(value),
                StyleProperty::ThemedForeground(role) => Some(theme.color(role)),
                _ => None,
            });

        let ink = authored.unwrap_or(theme.colors.ink);
        let muted = theme.colors.ink_muted;

        let editor_style = InputEditorStyle {
            foreground: color(if disabled { muted } else { ink }),
            muted_foreground: color(muted),
            caret: color(ink),
            ..InputEditorStyle::default()
        };

        let label: Option<SharedString> = spec.aria_label.clone().map(SharedString::from);

        ambient.log_field(label.clone(), disabled);

        let accessibility = InputAccessibility::new(Some(gpui::Role::TextInput))
            .with_label(label)
            .with_placeholder(
                (!spec.placeholder.is_empty())
                    .then(|| SharedString::from(spec.placeholder.clone())),
            );

        let write = self.text.write(&value);

        // A disabled field keeps its place but is no tab stop.
        let _ = self.field.read(cx).focus_handle(cx).tab_stop(!disabled);

        self.field.update(cx, |field, cx| {
            if write {
                field.set_value(value, window, cx);
            }

            if placeholder_changed {
                field.set_placeholder(spec.placeholder.clone(), window, cx);
            }

            field.set_disabled(disabled, cx);
            field.set_editor_style(editor_style);
            field.set_accessibility(accessibility);
        });

        // The default width and padding of a text field, under the classes.
        let element = div()
            .flex()
            .w(px(240.))
            .px(px(theme.spacing.sm))
            .py(px(theme.spacing.xs + theme.spacing.xxs));

        let mut element = apply_style(element, &spec.style, &theme);

        if self.field.read(cx).focus_handle(cx).is_focused(window) {
            element = apply_focused(element, &spec.style, &theme);
        }

        let id = spec.id.clone().unwrap_or_else(|| spec.location.display());
        let element = element.id(gpui::ElementId::Name(scoped_id(&self.ncx, &id).into()));

        let mut element = apply_variants(element, &spec.style, &theme, disabled)
            // A press on a disabled field must not focus it.
            .when(disabled, |element| {
                element.capture_any_mouse_down(|_, window, _| window.prevent_default())
            })
            .child(Input::new(&self.field));

        described
            .styled(&mut element)
            .report(listen(element, &dispatch))
    }
}

/// Defers the field and its node to materialization, where a window exists.
struct LazyTextInput {
    slot: Rc<InputSlot>,
    ncx: Cx,
    ambient: WeakAmbient,
}

impl RenderOnce for LazyTextInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let existing = self.slot.entity.borrow().clone();

        if let Some(entity) = existing {
            return entity.into_any_element();
        }

        // Binds the editing keys, once per application.
        rake_ui::init(cx);

        let props = Rc::clone(&self.slot.props);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectNodes, reused on every later render.
        let entity = cx.new(|cx| TextInputNode::new(self.ncx, self.ambient, props, window, cx));

        *self.slot.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

/// Redraws the field when the application writes its value or disabled state.
fn register_input_effect(slot: &Rc<InputSlot>, ncx: &Cx, ambient: &GpuiAmbient) {
    // The registry owns the slot; the effect only follows it.
    let slot = Rc::downgrade(slot);
    let ambient = ambient.downgrade();
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        let Some(slot) = slot.upgrade() else {
            return;
        };

        row_revision(ncx);

        let (value, disabled) = {
            let mut props = slot.props.borrow_mut();

            (props.value.get(ncx), (props.disabled)(ncx))
        };

        let drawn = slot
            .props
            .borrow()
            .drawn
            .as_ref()
            .is_some_and(|(drawn, was)| *drawn == value && *was == disabled);

        // By id: the node may be the one whose event is being handled.
        if !drawn
            && let Some(entity) = slot.entity.borrow().as_ref()
            && let Some(ambient) = ambient.upgrade()
        {
            ambient.notify(entity.entity_id());
        }
    });
}

/// Builds or refreshes the retained text field at `spec.location`.
pub(super) fn text_input(
    cx: &mut Setup<GpuiDirectBackend>,
    spec: TextInputSpec,
    value: Signal<String>,
    disabled: Box<dyn FnMut(&mut Cx) -> bool>,
    events: EventHandlers,
) -> AnyElement {
    let ncx = cx.cx().clone();
    let ambient = cx.ambient().clone();
    let location = spec.location.clone();

    let (key, existing) =
        ambient
            .nodes
            .borrow_mut()
            .next::<InputSlot>(ncx.owner().id(), &location, &ncx);

    let slot = if let Some(slot) = existing {
        let mut props = slot.props.borrow_mut();

        // Markup is not observed, so a changed prop asks for a draw itself.
        let changed = props.spec.placeholder != spec.placeholder
            || props.spec.class != spec.class
            || props.spec.aria_label != spec.aria_label;

        props.spec = spec;
        props.value = value;
        props.disabled = disabled;
        *props.events.borrow_mut() = events;
        drop(props);

        if changed && let Some(entity) = slot.entity.borrow().as_ref() {
            ambient.notify(entity.entity_id());
        }

        slot
    } else {
        let slot = Rc::new(InputSlot {
            entity: RefCell::new(None),
            props: Rc::new(RefCell::new(Props {
                spec,
                value,
                disabled,
                events: Rc::new(RefCell::new(events)),
                drawn: None,
            })),
        });

        ambient.nodes.borrow_mut().insert(key, slot.clone());

        register_input_effect(&slot, &ncx, &ambient);

        slot
    };

    ViewElement::new(LazyTextInput {
        slot,
        ambient: ambient.downgrade(),
        ncx,
    })
    .into_any_element()
}
