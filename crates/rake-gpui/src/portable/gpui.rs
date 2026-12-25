//! Hosting direct-lowered `view!` output inside ordinary GPUI [`Render`]
//! implementations.
//!
//! [`setup`] returns the construction context for one render of one entity:
//!
//! ```ignore
//! impl Render for Toolbar {
//!     fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//!         let mut setup = rake::portable::gpui::setup(window, cx);
//!
//!         rake::view!(gpui setup =>
//!             <div class="flex flex-row gap-2">
//!                 for tool in &self.tools {
//!                     <button id={tool.id} gpui:on-click={cx.listener(Self::pick)}>
//!                         {tool.label.clone()}
//!                     </button>
//!                 }
//!                 <Status />
//!             </div>
//!         )
//!     }
//! }
//! ```
//!
//! Each entity gets one neutral owner, created on its first render and
//! disposed when the entity is released. Portable components and `for` rows
//! keep their state under it, and disappear with the markup that built them.
//! Every signal and memo read while the [`HostSetup`] is alive makes the entity
//! render again when it changes.
//!
//! [`Render`]: ::gpui::Render

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use ::gpui::{
    AnyElement, App, AsyncApp, Context, Div, Element as _, ElementId, EntityId, FocusHandle,
    Global, KeyContext, Role, ScrollHandle, SharedString, Stateful, Window, accesskit, div,
    prelude::*,
};

use rake_reactive::{Cx, Memo, Runtime, Signal, Subscription, Tracking};

use rake_view_core::portable::{
    Backend, Bound, ButtonSpec, ContainerSpec, ElementKind, EventHandlers, Setup, SourceLocation,
    warn_unsupported,
};

use super::{
    DirtySink, GpuiHooks, accesskit_role, apply_semantics, apply_style, apply_variants,
    enable_tab_navigation,
};

use crate::portable_direct::{
    Described, Dispatch, GpuiAmbient, GpuiDirectBackend, add_events, base_container, listen,
    scoped_id,
};

struct HostState {
    cx: Cx,
    ambient: GpuiAmbient,
    /// Re-renders the entity when a value read by its last render changes.
    changes: Rc<RefCell<Option<Subscription>>>,
}

struct Hosts {
    runtime: Runtime,
    app: AsyncApp,
    sinks: Rc<RefCell<Vec<DirtySink>>>,
    entities: HashMap<EntityId, HostState>,
}

impl Global for Hosts {}

fn hosts(cx: &mut App) -> &mut Hosts {
    if !cx.has_global::<Hosts>() {
        let hooks = GpuiHooks::new(cx);
        let app = hooks.app.clone();
        let sinks = hooks.dirty_sinks.clone();
        let runtime = hooks.runtime();

        cx.set_global(Hosts {
            runtime,
            app,
            sinks,
            entities: HashMap::new(),
        });
    }

    cx.global_mut::<Hosts>()
}

/// The neutral runtime shared by every hosted view in this application.
///
/// Use it to provide context to hosted components, install the neutral theme,
/// or create signals that outlive one view.
pub fn runtime(cx: &mut App) -> Runtime {
    hosts(cx).runtime.clone()
}

fn release(entity: EntityId, cx: &mut App) {
    let Some(state) = hosts(cx).entities.remove(&entity) else {
        return;
    };

    state.changes.borrow_mut().take();
    state.cx.owner().dispose(&state.cx);
    state.ambient.clear();
}

/// The construction context for one render of a GPUI entity.
///
/// It dereferences to [`Setup<GpuiDirectBackend>`]. Drop it at the end of
/// `render` (returning the `view!` expression does that): dropping disposes the
/// state of markup this render no longer built and subscribes the entity to
/// the values it read.
#[must_use = "the render is only observed while the setup is alive"]
pub struct HostSetup {
    setup: Option<Setup<GpuiDirectBackend>>,
    tracking: Option<Tracking>,
    changes: Rc<RefCell<Option<Subscription>>>,
    ambient: GpuiAmbient,
    cx: Cx,
    entity: EntityId,
}

/// Returns the construction context for this render of the entity behind `cx`.
///
/// Call it once, at the start of [`Render::render`](::gpui::Render::render).
pub fn setup<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> HostSetup {
    let entity = cx.entity_id();

    if !hosts(cx).entities.contains_key(&entity) {
        let hosts = hosts(cx);

        let state = HostState {
            cx: hosts.runtime.root_cx().child(),
            ambient: GpuiAmbient::with_sink(hosts.app.clone(), &hosts.sinks),
            changes: Rc::default(),
        };

        hosts.entities.insert(entity, state);
        cx.on_release(move |_, cx| release(entity, cx)).detach();
    }

    let runtime = runtime(cx);

    super::theme::sync(cx, window, runtime);
    enable_tab_navigation(window, cx);

    let state = &hosts(cx).entities[&entity];

    let (ncx, ambient, changes) = (
        state.cx.clone(),
        state.ambient.clone(),
        state.changes.clone(),
    );

    // The previous render's subscription is stale from here on.
    changes.borrow_mut().take();

    let tracking = ncx.track();

    HostSetup {
        setup: Some(Setup::new(ncx.clone(), ambient.clone())),
        tracking: Some(tracking),
        changes,
        ambient,
        cx: ncx,
        entity,
    }
}

impl HostSetup {
    /// Returns the signal created at this call site, creating it from `value`
    /// on the first render.
    ///
    /// Unlike [`Setup::signal`], repeating the call on later renders returns
    /// the same signal. A render that skips the call drops it.
    #[track_caller]
    pub fn signal<T: 'static>(&mut self, value: T) -> Signal<T> {
        self.retained(std::panic::Location::caller(), |cx| cx.signal(value))
    }

    /// Returns the memo created at this call site on the first render.
    ///
    /// Later renders keep the first `compute`, so it should read signals rather
    /// than capture values that change between renders.
    #[track_caller]
    pub fn memo<T, F>(&mut self, compute: F) -> Memo<T>
    where
        T: PartialEq + 'static,
        F: FnMut(&mut Cx) -> T + 'static,
    {
        self.retained(std::panic::Location::caller(), |cx| cx.memo(compute))
    }

    /// Sets something of the window when `value` changes: on the first render
    /// that reaches this call, and on each later one whose value differs.
    ///
    /// `apply` runs once the current render is over. The last value is kept at
    /// the call site, as with [`Self::signal`], so a render that skips the call
    /// forgets it and the next one applies again.
    ///
    /// ```ignore
    /// let blurred = dark.get(setup.cx());
    ///
    /// setup.window_effect(window, cx, blurred, |blurred, window, _| {
    ///     window.set_background_appearance(appearance(blurred));
    /// });
    /// ```
    #[track_caller]
    pub fn window_effect<T: Clone + PartialEq + 'static>(
        &mut self,
        window: &Window,
        cx: &mut App,
        value: T,
        apply: impl FnOnce(T, &mut Window, &mut App) + 'static,
    ) {
        let applied = self.retained(std::panic::Location::caller(), |_| {
            Rc::new(RefCell::new(None::<T>))
        });

        if applied.borrow().as_ref() == Some(&value) {
            return;
        }

        *applied.borrow_mut() = Some(value.clone());
        window.defer(cx, move |window, cx| apply(value, window, cx));
    }

    fn retained<H: Clone + 'static>(
        &mut self,
        caller: &'static std::panic::Location<'static>,
        create: impl FnOnce(&mut Cx) -> H,
    ) -> H {
        let location = SourceLocation::new(caller.file(), caller.line(), caller.column());
        let occurrence = self.occurrence(&location);

        self.scope(
            ("rake::portable::gpui::retained", location, occurrence),
            |setup| {
                let ncx = setup.cx();

                if let Some(handle) = ncx.owner_context::<H>() {
                    return handle;
                }

                let handle = create(ncx);

                ncx.provide(handle.clone());

                handle
            },
        )
    }
}

impl Deref for HostSetup {
    type Target = Setup<GpuiDirectBackend>;

    fn deref(&self) -> &Self::Target {
        self.setup.as_ref().expect("present until drop")
    }
}

impl DerefMut for HostSetup {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.setup.as_mut().expect("present until drop")
    }
}

impl Drop for HostSetup {
    fn drop(&mut self) {
        // Ending the pass disposes unbuilt scopes; then their nodes can go.
        self.setup.take();
        self.ambient.sweep(&self.cx);

        if let Some(tracking) = self.tracking.take() {
            // The runtime stores the callback, so it must not own the tree.
            let ambient = self.ambient.downgrade();
            let entity = self.entity;

            *self.changes.borrow_mut() = tracking.subscribe(move || {
                if let Some(ambient) = ambient.upgrade() {
                    ambient.notify(entity);
                }
            });
        }
    }
}

/// The GPUI-only per-node hooks behind the `gpui:` attribute namespace.
///
/// `view!(gpui …)` calls these, so `gpui:key-context="Editor"` is
/// `.gpui_key_context("Editor")`. `gpui:on-*` attributes take the same event
/// names and listeners as `on:*` in plain `view!`.
pub trait NodeExt: StatefulInteractiveElement + Styled + Sized {
    /// `gpui:focus={&handle}`
    fn gpui_focus(self, handle: &FocusHandle) -> Self {
        self.track_focus(handle)
    }

    /// `gpui:key-context="Name"`
    fn gpui_key_context<C, E>(self, context: C) -> Self
    where
        C: TryInto<KeyContext, Error = E>,
        E: std::fmt::Display,
    {
        self.key_context(context)
    }

    /// `gpui:style={|element| element}`
    fn gpui_style(self, style: impl FnOnce(Self) -> Self) -> Self {
        style(self)
    }

    /// `gpui:role={role}`
    fn gpui_role(self, role: Role) -> Self {
        self.role(role)
    }

    /// `gpui:aria-label={text}`
    fn gpui_aria_label(self, label: impl Into<SharedString>) -> Self {
        self.aria_label(label)
    }

    /// `gpui:aria-description={text}`
    fn gpui_aria_description(self, description: impl Into<SharedString>) -> Self {
        self.aria_description(description)
    }

    /// `gpui:aria-keyshortcuts={text}`
    fn gpui_aria_keyshortcuts(self, shortcuts: impl Into<SharedString>) -> Self {
        self.aria_keyshortcuts(shortcuts)
    }

    /// `gpui:aria-expanded={bool}`
    fn gpui_aria_expanded(self, expanded: bool) -> Self {
        self.aria_expanded(expanded)
    }

    /// `gpui:scroll={&handle}`
    fn gpui_scroll(self, handle: &ScrollHandle) -> Self {
        self.track_scroll(handle)
    }

    /// `gpui:tooltip={builder}`
    fn gpui_tooltip(
        self,
        tooltip: impl Fn(&mut Window, &mut App) -> ::gpui::AnyView + 'static,
    ) -> Self {
        self.tooltip(tooltip)
    }
}

impl NodeExt for Stateful<Div> {}

fn element_id(id: Option<String>, fallback: &'static str) -> ElementId {
    ElementId::Name(id.map_or_else(|| SharedString::new_static(fallback), SharedString::from))
}

/// The element of one container in `view!(gpui …)` output, without children.
#[doc(hidden)]
pub fn container(
    cx: &mut Setup<GpuiDirectBackend>,
    mut spec: ContainerSpec,
    fallback_id: &'static str,
) -> Stateful<Div> {
    let id = element_id(spec.id.take(), fallback_id);

    if spec.kind == Some(ElementKind::LineBreak) {
        return div().id(id).child("\n");
    }

    let element = base_container(cx, &spec).id(id);
    let theme = rake_theme::resolve(cx.cx());
    let values = spec.semantics.values(cx.cx());
    let disabled = values.disabled == Some(true);
    let element = apply_variants(element, &spec.style, &theme, disabled);

    let role = spec.role().map(accesskit_role).or_else(|| {
        (spec.kind == Some(ElementKind::Paragraph)).then_some(accesskit::Role::Paragraph)
    });

    let level = match spec.kind {
        Some(ElementKind::Heading(level)) => Some(level),
        _ => None,
    };

    let label = values.name.clone().or(spec.aria_label);
    let element = apply_semantics(element, role, level, label, &values);

    cx.ambient().log_accessibility(&element, disabled);

    element
}

/// What one container of `view!(gpui …)` output was written as, for the
/// inspector. `has_id` says whether the markup authored an id: a fallback one
/// is not reported.
#[doc(hidden)]
pub fn describe_container(
    spec: &ContainerSpec,
    has_id: bool,
    handlers: &'static [&'static str],
) -> Described {
    Described::new(
        spec.kind,
        spec.id.as_deref().filter(|_| has_id),
        spec.class.as_deref(),
        &spec.style,
        handlers.iter().copied(),
        &spec.location,
    )
}

/// [`describe_container`] for a button.
#[doc(hidden)]
pub fn describe_button(
    spec: &ButtonSpec,
    has_id: bool,
    handlers: &'static [&'static str],
) -> Described {
    Described::new(
        Some(ElementKind::Button),
        spec.id.as_deref().filter(|_| has_id),
        spec.class.as_deref(),
        &spec.style,
        handlers.iter().copied(),
        &spec.location,
    )
}

/// One `{expression}` child of `view!(gpui …)`. A string is reported to the
/// inspector where it was written; an element already reports itself.
#[doc(hidden)]
pub fn child<E: IntoElement>(value: E, location: SourceLocation) -> AnyElement {
    #[cfg(feature = "devtools")]
    {
        let element = value.into_element();

        if (&element as &dyn std::any::Any).is::<SharedString>() {
            return crate::inspection::inspect(element)
                .authored_at(&location.file, location.line, location.column)
                .markup_text()
                .into_any_element();
        }

        element.into_any_element()
    }

    #[cfg(not(feature = "devtools"))]
    {
        let _ = location;

        value.into_any_element()
    }
}

/// The element of one button in `view!(gpui …)` output, without its label.
#[doc(hidden)]
pub fn button(
    cx: &mut Setup<GpuiDirectBackend>,
    mut spec: ButtonSpec,
    fallback_id: &'static str,
) -> Stateful<Div> {
    let theme = rake_theme::resolve(cx.cx());
    let role = accesskit_role(spec.role());
    let values = spec.semantics.values(cx.cx());
    let disabled = values.disabled == Some(true);
    let mut element = div();

    if !disabled {
        element = element.cursor_pointer();
    }

    let element = apply_style(element, &spec.style, &theme)
        .id(element_id(spec.id.take(), fallback_id))
        .focusable()
        .tab_stop(!disabled);

    let element = apply_variants(element, &spec.style, &theme, disabled);
    let label = values.name.clone().or(spec.aria_label);
    let element = apply_semantics(element, Some(role), None, label, &values);

    cx.ambient().log_accessibility(&element, disabled);

    element
}

/// A control takes the keyboard, unless it is disabled.
fn focusable_control(
    element: Stateful<Div>,
    cx: &mut Setup<GpuiDirectBackend>,
    disabled: Option<&Bound<bool>>,
) -> Stateful<Div> {
    if !matches!(
        element.a11y_role(),
        Some(Role::Button | Role::CheckBox | Role::Switch | Role::Link | Role::Tab)
    ) {
        return element;
    }

    let disabled = disabled.is_some_and(|disabled| disabled.get(cx.cx()));

    element.focusable().tab_stop(!disabled)
}

/// Attaches the portable `on:` handlers of one `view!(gpui …)` element.
#[doc(hidden)]
pub fn events(
    element: Stateful<Div>,
    cx: &mut Setup<GpuiDirectBackend>,
    events: EventHandlers,
    disabled: Option<Bound<bool>>,
) -> Stateful<Div> {
    let ambient = cx.ambient().clone();
    let element = focusable_control(element, cx, disabled.as_ref());

    add_events(element, events, disabled, cx.cx(), &ambient)
}

/// Qualifies an element's id with its owner, for the hover state GPUI keeps by
/// id, which `for` rows built at one location must not share.
#[doc(hidden)]
pub fn hover_id(
    cx: &mut Setup<GpuiDirectBackend>,
    id: &mut Option<String>,
    fallback_id: &'static str,
) {
    *id = Some(scoped_id(cx.cx(), id.as_deref().unwrap_or(fallback_id)));
}

/// The key one element's focus handle is kept under.
#[doc(hidden)]
pub fn focus_key(
    cx: &mut Setup<GpuiDirectBackend>,
    id: Option<&str>,
    fallback_id: &'static str,
) -> String {
    format!(
        "{}/{}",
        scoped_id(cx.cx(), fallback_id),
        id.unwrap_or_default()
    )
}

/// The focus listeners of one `view!(gpui …)` element, attached once it has its
/// children.
#[doc(hidden)]
pub struct FocusTarget {
    key: String,
    dispatch: Dispatch,
}

/// [`events`] for an element that also reports focus changes.
#[doc(hidden)]
pub fn focus_events(
    element: Stateful<Div>,
    cx: &mut Setup<GpuiDirectBackend>,
    events: EventHandlers,
    disabled: Option<Bound<bool>>,
    key: String,
) -> (Stateful<Div>, FocusTarget) {
    let ambient = cx.ambient().clone();
    let element = focusable_control(element, cx, disabled.as_ref());

    let dispatch =
        Dispatch::new(Rc::new(RefCell::new(events)), cx.cx(), &ambient).refusing(disabled);

    (listen(element, &dispatch), FocusTarget { key, dispatch })
}

/// Finishes an element built by [`focus_events`].
#[doc(hidden)]
pub fn observe_focus(
    element: Stateful<Div>,
    target: FocusTarget,
    described: Described,
) -> AnyElement {
    crate::portable_direct::observe_focus(element, target.key, &target.dispatch, described)
}

/// Warns when `view!(gpui …)` is built where nothing observes its reads.
#[doc(hidden)]
pub fn expect_observed(cx: &mut Setup<GpuiDirectBackend>, file: &'static str, line: u32) {
    if cfg!(debug_assertions) && !cx.cx().is_tracking() {
        warn_unsupported(
            GpuiDirectBackend::NAME,
            "view!(gpui) outside rake::portable::gpui::setup does not observe signal reads",
            &SourceLocation::new(file, line, 1),
        );
    }
}

#[cfg(test)]
mod tests {
    use portable_counter::{Counter, CounterProps};

    use super::*;
    use crate::portable::theme;
    // The parent module would otherwise shadow the crate.
    use ::gpui;

    struct Effects {
        value: u32,
        applied: Rc<RefCell<Vec<u32>>>,
    }

    impl gpui::Render for Effects {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let applied = self.applied.clone();

            setup(window, cx).window_effect(window, cx, self.value, move |value, _, _| {
                applied.borrow_mut().push(value);
            });

            div()
        }
    }

    #[gpui::test]
    fn a_window_effect_runs_when_its_value_changes(cx: &mut gpui::TestAppContext) {
        let applied = Rc::new(RefCell::new(Vec::new()));
        let seen = applied.clone();

        let window = cx.add_window(move |_, _| Effects {
            value: 1,
            applied: seen,
        });

        cx.run_until_parked();

        for value in [1, 2, 2, 1] {
            window
                .update(cx, |view, _, cx| {
                    view.value = value;
                    cx.notify();
                })
                .expect("the window is open");
            cx.run_until_parked();
        }

        assert_eq!(*applied.borrow(), [1, 2, 1]);
    }

    struct Hosted {
        /// Captured by every row, so it counts the lists still retained.
        probe: Rc<()>,
    }

    impl gpui::Render for Hosted {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut host = setup(window, cx);
            let probe = self.probe.clone();

            let rows = GpuiDirectBackend::keyed(
                &mut host,
                SourceLocation::new("test", 0, 0),
                |_| vec![1_u32, 2],
                |row| *row,
                move |_, setup| {
                    let _ = &probe;

                    GpuiDirectBackend::text(setup, "row")
                },
            );

            let counter = Counter::<GpuiDirectBackend>::new(CounterProps {}).instantiate(&mut host);

            div().child(rows).child(counter)
        }
    }

    #[gpui::test]
    fn releasing_hosted_views_frees_their_nodes_and_runtime(cx: &mut gpui::TestAppContext) {
        let probe = Rc::new(());
        let row_probe = probe.clone();
        let window = cx.add_window(move |_, _| Hosted { probe: row_probe });

        cx.run_until_parked();

        assert!(Rc::strong_count(&probe) > 2, "the keyed rows were built");

        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            Rc::strong_count(&probe),
            1,
            "a released view kept its retained nodes"
        );

        let weak = cx.update(|app| runtime(app).downgrade());

        // The application's own holders of the shared runtime.
        cx.update(|app| {
            app.remove_global::<Hosts>();
            theme::forget(app);
        });
        cx.run_until_parked();

        assert!(
            weak.upgrade().is_none(),
            "the hosted runtime outlived its holders"
        );
    }
}
