//! The portable `on:` handlers of one element as GPUI listeners.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, ElementId, FocusHandle, IntoElement, MouseButton, RenderOnce,
    Stateful, Subscription, ViewElement, Window, prelude::*,
};

use rake_reactive::Cx;

use rake_view_core::portable::{Bound, EventHandlers, FocusEvent, KeyEventKind};

use super::{Described, GpuiAmbient};
use crate::portable::{portable_click, portable_key, portable_pointer};

/// The portable handlers of one element and what it takes to run one.
#[derive(Clone)]
pub(crate) struct Dispatch {
    events: Rc<RefCell<EventHandlers>>,
    ncx: Cx,
    ambient: GpuiAmbient,
    /// The control's `disabled` state.
    disabled: Option<Bound<bool>>,
}

impl Dispatch {
    pub(crate) fn new(events: Rc<RefCell<EventHandlers>>, ncx: &Cx, ambient: &GpuiAmbient) -> Self {
        Self {
            events,
            ncx: ncx.clone(),
            ambient: ambient.clone(),
            disabled: None,
        }
    }

    /// Refuses activation, keys and presses while `disabled` is true.
    pub(crate) fn refusing(mut self, disabled: Option<Bound<bool>>) -> Self {
        self.disabled = disabled;

        self
    }

    /// Read as it is asked: a control disabled since it was drawn refuses.
    fn is_disabled(&self) -> bool {
        let mut cx = self.ncx.clone();

        self.disabled
            .as_ref()
            .is_some_and(|disabled| disabled.get(&mut cx))
    }

    /// [`Dispatch::run`] for what a disabled control does not take.
    fn act(&self, app: &mut App, handle: impl FnOnce(&mut EventHandlers, &mut Cx)) {
        if !self.is_disabled() {
            self.run(app, handle);
        }
    }

    /// Runs one handler, then applies what it wrote.
    pub(super) fn run(&self, app: &mut App, handle: impl FnOnce(&mut EventHandlers, &mut Cx)) {
        let mut handler_cx = self.ncx.clone();

        handle(&mut self.events.borrow_mut(), &mut handler_cx);
        self.ncx.runtime().flush();
        self.ambient.drain_dirty(app);
    }
}

/// Wraps portable handlers in GPUI listeners that flush the runtime and drain
/// the resulting notifications. Focus, blur and text handlers need retained
/// state, which the focus wrapper and the text field add.
pub(crate) fn add_events(
    element: Stateful<Div>,
    events: EventHandlers,
    disabled: Option<Bound<bool>>,
    ncx: &Cx,
    ambient: &GpuiAmbient,
) -> Stateful<Div> {
    let dispatch = Dispatch::new(Rc::new(RefCell::new(events)), ncx, ambient).refusing(disabled);

    listen(element, &dispatch)
}

/// Attaches a listener for every click, key and pointer handler of `dispatch`.
pub(crate) fn listen(mut element: Stateful<Div>, dispatch: &Dispatch) -> Stateful<Div> {
    let (click, secondary, key_down, key_up, pointer_down, pointer_up, hover) = {
        let events = dispatch.events.borrow();

        (
            events.on_click.is_some(),
            events.on_secondary_click.is_some(),
            events.on_key_down.is_some(),
            events.on_key_up.is_some(),
            events.on_pointer_down.is_some(),
            events.on_pointer_up.is_some(),
            events.on_pointer_enter.is_some() || events.on_pointer_leave.is_some(),
        )
    };

    if click {
        let dispatch = dispatch.clone();

        element = element.on_click(move |event, _window, app| {
            dispatch.act(app, |events, cx| {
                if let Some(handler) = events.on_click.as_mut() {
                    handler(portable_click(event), cx);
                }
            });
        });
    }

    if secondary {
        let dispatch = dispatch.clone();

        element = element.on_aux_click(move |event, _window, app| {
            if !event.is_right_click() {
                return;
            }

            // The innermost handler answers, as a context menu would.
            app.stop_propagation();
            dispatch.act(app, |events, cx| {
                if let Some(handler) = events.on_secondary_click.as_mut() {
                    let event = portable_pointer(
                        event.modifiers(),
                        event.position(),
                        Some(MouseButton::Right),
                    );

                    handler(event, cx);
                }
            });
        });
    }

    if key_down {
        let dispatch = dispatch.clone();

        element = element.on_key_down(move |event, _window, app| {
            dispatch.act(app, |events, cx| {
                if let Some(handler) = events.on_key_down.as_mut() {
                    handler(
                        portable_key(KeyEventKind::Down, &event.keystroke, event.is_held),
                        cx,
                    );
                }
            });
        });
    }

    if key_up {
        let dispatch = dispatch.clone();

        element = element.on_key_up(move |event, _window, app| {
            dispatch.act(app, |events, cx| {
                if let Some(handler) = events.on_key_up.as_mut() {
                    handler(portable_key(KeyEventKind::Up, &event.keystroke, false), cx);
                }
            });
        });
    }

    if pointer_down {
        let dispatch = dispatch.clone();

        element = element.on_any_mouse_down(move |event, _window, app| {
            dispatch.act(app, |events, cx| {
                if let Some(handler) = events.on_pointer_down.as_mut() {
                    handler(
                        portable_pointer(event.modifiers, event.position, Some(event.button)),
                        cx,
                    );
                }
            });
        });
    }

    if pointer_up {
        let dispatch = dispatch.clone();

        element
            .interactivity()
            .on_any_mouse_up(move |event, _window, app| {
                dispatch.act(app, |events, cx| {
                    if let Some(handler) = events.on_pointer_up.as_mut() {
                        handler(
                            portable_pointer(event.modifiers, event.position, Some(event.button)),
                            cx,
                        );
                    }
                });
            });
    }

    // GPUI takes one hover listener per element, so enter and leave share it.
    if hover {
        let dispatch = dispatch.clone();

        element = element.on_hover(move |hovered, window, app| {
            let event = portable_pointer(window.modifiers(), window.mouse_position(), None);

            dispatch.run(app, |events, cx| {
                let handler = if *hovered {
                    events.on_pointer_enter.as_mut()
                } else {
                    events.on_pointer_leave.as_mut()
                };

                if let Some(handler) = handler {
                    handler(event, cx);
                }
            });
        });
    }

    element
}

/// Reports `on:focus` and `on:blur` of an element that takes focus.
///
/// GPUI reports focus changes to subscribers of a handle, not to elements, so
/// the handle and its subscriptions are kept as keyed element state.
pub(super) struct FocusObserved {
    element: Stateful<Div>,
    key: ElementId,
    dispatch: Dispatch,
    /// Reported around the element once it tracks focus: the inspector reads
    /// an element's role and name, which a wrapper of this view would not have.
    #[cfg_attr(
        not(feature = "devtools"),
        expect(dead_code, reason = "without an inspector nothing is reported")
    )]
    described: Described,
}

struct FocusState {
    handle: FocusHandle,
    dispatch: Dispatch,
    _subscriptions: [Subscription; 2],
}

impl FocusState {
    fn new(dispatch: Dispatch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let handle = cx.focus_handle().tab_stop(true);

        let focus = cx.on_focus(&handle, window, |state: &mut Self, _, cx| {
            state.dispatch.run(cx, |events, cx| {
                if let Some(handler) = events.on_focus.as_mut() {
                    handler(FocusEvent::default(), cx);
                }
            });
        });

        let blur = cx.on_blur(&handle, window, |state: &mut Self, _, cx| {
            state.dispatch.run(cx, |events, cx| {
                if let Some(handler) = events.on_blur.as_mut() {
                    handler(FocusEvent::default(), cx);
                }
            });
        });

        Self {
            handle,
            dispatch,
            _subscriptions: [focus, blur],
        }
    }
}

impl RenderOnce for FocusObserved {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let dispatch = self.dispatch.clone();

        let state = window.use_keyed_state(self.key, cx, move |window, cx| {
            FocusState::new(dispatch, window, cx)
        });

        // A disabled control keeps its place but is no tab stop.
        let enabled = !self.dispatch.is_disabled();

        // Handlers are rebuilt with the markup; the subscriptions are not.
        let handle = state.update(cx, |state, _| {
            state.dispatch = self.dispatch;
            state.handle = state.handle.clone().tab_stop(enabled);

            state.handle.clone()
        });

        let element = self.element.track_focus(&handle);

        #[cfg(feature = "devtools")]
        {
            self.described.report(element)
        }

        #[cfg(not(feature = "devtools"))]
        {
            element
        }
    }
}

/// Finishes an element whose markup may listen for focus changes: `key` must be
/// unique to the element, because the focus handle is kept under it.
pub(crate) fn observe_focus(
    element: Stateful<Div>,
    key: String,
    dispatch: &Dispatch,
    described: Described,
) -> AnyElement {
    let observes = {
        let events = dispatch.events.borrow();

        events.on_focus.is_some() || events.on_blur.is_some()
    };

    if !observes {
        return described.report(element);
    }

    ViewElement::new(FocusObserved {
        element,
        key: ElementId::Name(key.into()),
        dispatch: dispatch.clone(),
        described,
    })
    .into_any_element()
}
