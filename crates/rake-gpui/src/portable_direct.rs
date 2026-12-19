//! Direct backend-generic lowering spike for GPUI.
//!
//! [`GpuiDirectBackend`] implements [`Backend`] with `View = AnyElement`: every
//! constructor emits real GPUI elements during construction instead of
//! recording a `PortableView` tree that `PortableRoot` interprets on every
//! draw. This is the shape `docs/rfcs/direct-view-lowering.md` proposes for the
//! single production lowering.
//!
//! Reactive nodes materialize as small GPUI entities. A neutral effect
//! recomputes dependencies and schedules `cx.notify()` through an [`AsyncApp`]
//! installed by [`install_direct_app`]; the entity's `Render` re-runs the
//! node's compute closure. Stateless nodes (containers, text, buttons) are
//! plain elements and redraw for free when an ancestor entity invalidates.
//!
//! Construction is idempotent across re-renders through a per-tree
//! [`DirectShared`] registry keyed by `(owner, ordinal)`: `bound_text`,
//! `keyed`, and `conditional` reuse their slot on the next pass, refresh their
//! closures, and skip re-registering effects. The RFC replaces ordinals with
//! `SourceLocation` parameters on the trait; the spike keeps production
//! signatures untouched.
//!
//! This module is spike-only: it is not reachable from `view!` and exists to
//! prove the lowering compiles and behaves on both backends.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AsyncApp, Context, Div, Entity, IntoElement, Render, RenderOnce, ViewElement,
    Window, div, prelude::*,
};

use rake_reactive::{Cx, Owner};

use rake_view_core::portable::{
    Backend, ButtonSpec, Capabilities, Capability, ClickEvent, ContainerSpec, Direction,
    ElementKind, EventHandlers, KeyEventKind, Setup, SourceLocation,
};

use super::portable::{apply_style, base_direction, portable_click, portable_key};

/// Per-tree state shared by every node of one direct-lowered view: the node
/// slot registry plus per-owner construction ordinals.
#[derive(Default)]
struct DirectShared {
    slots: HashMap<(Owner, u32), Box<dyn Any>>,
    ordinals: HashMap<Owner, u32>,
}

impl DirectShared {
    fn key(&mut self, owner: Owner) -> (Owner, u32) {
        let ordinal = self.ordinals.entry(owner).or_insert(0);
        let key = (owner, *ordinal);

        *ordinal += 1;

        key
    }

    fn reset(&mut self, owner: Owner) {
        self.ordinals.remove(&owner);
    }
}

type Shared = Rc<RefCell<DirectShared>>;

fn shared(cx: &Cx) -> Option<Shared> {
    cx.context()
}

fn purge_owner(cx: &Cx) {
    let owner = cx.owner();

    if let Some(nodes) = shared(cx) {
        let mut nodes = nodes.borrow_mut();

        nodes.ordinals.remove(&owner);
        nodes
            .slots
            .retain(|(slot_owner, _), _| *slot_owner != owner);
    }
}

thread_local! {
    static DIRECT_APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
}

/// Installs the GPUI app handle used to schedule entity notifications.
///
/// The spike reads the handle from a thread-local instead of threading
/// `AsyncApp` through [`Setup`]; the production trait grows an ambient context
/// parameter instead (see the RFC).
pub fn install_direct_app(app: AsyncApp) {
    DIRECT_APP.with(|slot| *slot.borrow_mut() = Some(app));
}

fn direct_app() -> AsyncApp {
    DIRECT_APP.with(|slot| {
        slot.borrow()
            .clone()
            .expect("install_direct_app must run before constructing direct views")
    })
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirectStats {
    bound_text_created: u32,
    bound_text_renders: u32,
    keyed_created: u32,
    keyed_rows_rendered: u32,
    keyed_rows_built: u32,
    keyed_rows_disposed: u32,
    conditional_created: u32,
    conditional_renders: u32,
    conditional_disposed: u32,
}

#[cfg(test)]
thread_local! {
    static DIRECT_STATS: RefCell<DirectStats> = RefCell::new(DirectStats::default());
}

#[cfg(test)]
fn bump(f: impl FnOnce(&mut DirectStats)) {
    DIRECT_STATS.with(|stats| f(&mut stats.borrow_mut()));
}

#[cfg(test)]
fn direct_stats() -> DirectStats {
    DIRECT_STATS.with(|stats| *stats.borrow())
}

#[cfg(test)]
fn reset_direct_stats() {
    DIRECT_STATS.with(|stats| *stats.borrow_mut() = DirectStats::default());
}

fn notify_entity<V: 'static>(entity: &Entity<V>) {
    let entity = entity.clone();
    let app = direct_app();

    app.spawn(async move |app| {
        entity.update(app, |_, cx| cx.notify());
    })
    .detach();
}

type TextCompute = Rc<RefCell<Box<dyn FnMut(&mut Cx) -> String>>>;
type ItemsCompute<T> = Box<dyn FnMut(&mut Cx) -> Vec<T>>;
type KeyCompute<T, K> = Box<dyn Fn(&T) -> K>;
type RowCompute<T> = Box<dyn FnMut(T, &mut Setup<GpuiDirectBackend>) -> AnyElement>;
type SelectCompute<K> = Box<dyn FnMut(&mut Cx) -> K>;
type BranchCompute<K> = Box<dyn FnMut(K, &mut Setup<GpuiDirectBackend>) -> AnyElement>;
type ClickCompute = Box<dyn FnMut(ClickEvent, &mut Cx)>;
type DirectBuild = Rc<dyn Fn(&mut Setup<GpuiDirectBackend>) -> AnyElement>;

struct BoundTextSlot {
    entity: RefCell<Option<Entity<BoundTextNode>>>,
    compute: TextCompute,
}

struct BoundTextNode {
    ncx: Cx,
    compute: TextCompute,
}

impl Render for BoundTextNode {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.bound_text_renders += 1);

        let text = {
            let mut compute = self.compute.borrow_mut();

            (**compute)(&mut self.ncx)
        };

        div().child(text).into_any_element()
    }
}

/// Defers [`BoundTextNode`] entity creation to element materialization, where
/// `&mut App` is available. The produced `Entity` is cached in the slot so the
/// next construction pass reuses it instead of recreating the subtree.
struct LazyBoundText {
    slot: Rc<BoundTextSlot>,
    ncx: Cx,
}

impl RenderOnce for LazyBoundText {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.bound_text_created += 1);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectShared, reused on every later render.
        let entity = cx.new(|_cx| BoundTextNode {
            ncx: self.ncx,
            compute: Rc::clone(&self.slot.compute),
        });

        *self.slot.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

fn bound_text_materialized(slot: &Rc<BoundTextSlot>, ncx: Cx) -> AnyElement {
    if let Some(entity) = slot.entity.borrow().clone() {
        return entity.into_any_element();
    }

    ViewElement::new(LazyBoundText {
        slot: Rc::clone(slot),
        ncx,
    })
    .into_any_element()
}

fn register_bound_text_effect(slot: &Rc<BoundTextSlot>, ncx: &Cx) {
    let slot = Rc::clone(slot);
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        // Recompute to (re)track reactive dependencies.
        let _ = {
            let mut compute = slot.compute.borrow_mut();

            (**compute)(ncx)
        };

        let entity = slot.entity.borrow().clone();

        if let Some(entity) = entity {
            notify_entity(&entity);
        }
    });
}

fn keyed_state<T, K>() -> KeyedState<T, K> {
    KeyedState {
        entries: HashMap::new(),
        order: Vec::new(),
        evaluated: false,
    }
}

struct KeyedState<T, K> {
    entries: HashMap<K, (Owner, Cx, T)>,
    order: Vec<K>,
    evaluated: bool,
}

struct KeyedShared<T, K> {
    entity: RefCell<Option<Entity<KeyedRowsNode<T, K>>>>,
    items: Rc<RefCell<ItemsCompute<T>>>,
    key: Rc<RefCell<KeyCompute<T, K>>>,
    row: Rc<RefCell<RowCompute<T>>>,
    state: RefCell<KeyedState<T, K>>,
}

struct KeyedRowsNode<T, K> {
    ncx: Cx,
    keyed: Rc<KeyedShared<T, K>>,
}

impl<T, K> Render for KeyedRowsNode<T, K>
where
    T: Clone + 'static,
    K: Eq + Hash + Clone + 'static,
{
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.keyed_rows_rendered += 1);

        if !self.keyed.state.borrow().evaluated {
            let mut ncx = self.ncx.clone();

            keyed_evaluate(&self.keyed, &mut ncx);
        }

        let state = self.keyed.state.borrow();
        let mut element = div().flex().flex_col();

        for key in &state.order {
            let Some((owner, row_cx, item)) = state
                .entries
                .get(key)
                .map(|(owner, row_cx, item)| (*owner, row_cx.clone(), item.clone()))
            else {
                continue;
            };

            if let Some(nodes) = shared(&self.ncx) {
                nodes.borrow_mut().reset(owner);
            }

            let mut setup = Setup::<GpuiDirectBackend>::new(row_cx, ());

            let view = {
                let mut row = self.keyed.row.borrow_mut();

                (**row)(item, &mut setup)
            };

            #[cfg(test)]
            bump(|stats| stats.keyed_rows_built += 1);

            element = element.child(view);
        }

        element.into_any_element()
    }
}

struct LazyKeyedRows<T, K> {
    keyed: Rc<KeyedShared<T, K>>,
    ncx: Cx,
}

impl<T, K> RenderOnce for LazyKeyedRows<T, K>
where
    T: Clone + 'static,
    K: Eq + Hash + Clone + 'static,
{
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.keyed_created += 1);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectShared, reused on every later render.
        let entity = cx.new(|_cx| KeyedRowsNode {
            ncx: self.ncx,
            keyed: Rc::clone(&self.keyed),
        });

        *self.keyed.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

fn keyed_materialized<T, K>(keyed: &Rc<KeyedShared<T, K>>, ncx: Cx) -> AnyElement
where
    T: Clone + 'static,
    K: Eq + Hash + Clone + 'static,
{
    if let Some(entity) = keyed.entity.borrow().clone() {
        return entity.into_any_element();
    }

    ViewElement::new(LazyKeyedRows {
        keyed: Rc::clone(keyed),
        ncx,
    })
    .into_any_element()
}

fn keyed_evaluate<T, K>(keyed: &KeyedShared<T, K>, ncx: &mut Cx)
where
    T: Clone + 'static,
    K: Eq + Hash + Clone + 'static,
{
    let values = {
        let mut items = keyed.items.borrow_mut();

        (**items)(ncx)
    };

    let mut order = Vec::with_capacity(values.len());
    let mut seen = HashSet::with_capacity(values.len());

    for value in values {
        let item_key = {
            let key = keyed.key.borrow();

            key(&value)
        };

        if !seen.insert(item_key.clone()) {
            panic!("duplicate portable key in direct keyed list");
        }

        order.push(item_key.clone());

        let mut state = keyed.state.borrow_mut();

        match state.entries.get_mut(&item_key) {
            Some((_, _, stored)) => *stored = value,
            None => {
                let row_cx = ncx.child();

                state
                    .entries
                    .insert(item_key, (row_cx.owner(), row_cx, value));
            }
        }
    }

    let removed: Vec<K> = {
        let state = keyed.state.borrow();

        state
            .entries
            .keys()
            .filter(|key| !seen.contains(*key))
            .cloned()
            .collect()
    };

    for item_key in removed {
        let (owner, row_cx, _) = keyed
            .state
            .borrow_mut()
            .entries
            .remove(&item_key)
            .expect("removed key must exist");

        #[cfg(test)]
        bump(|stats| stats.keyed_rows_disposed += 1);

        owner.dispose(&row_cx);
        purge_owner(&row_cx);
    }

    {
        let mut state = keyed.state.borrow_mut();

        state.order = order;
        state.evaluated = true;
    }

    let entity = keyed.entity.borrow().clone();

    if let Some(entity) = entity {
        notify_entity(&entity);
    }
}

fn register_keyed_effect<T, K>(keyed: &Rc<KeyedShared<T, K>>, ncx: &Cx)
where
    T: Clone + 'static,
    K: Eq + Hash + Clone + 'static,
{
    let keyed = Rc::clone(keyed);
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        keyed_evaluate(&keyed, ncx);
    });
}

struct ConditionalShared<K> {
    entity: RefCell<Option<Entity<ConditionalNode<K>>>>,
    select: Rc<RefCell<SelectCompute<K>>>,
    branch: Rc<RefCell<BranchCompute<K>>>,
    current: RefCell<Option<(K, Owner, Cx)>>,
    evaluated: Cell<bool>,
}

struct ConditionalNode<K> {
    ncx: Cx,
    conditional: Rc<ConditionalShared<K>>,
}

impl<K> Render for ConditionalNode<K>
where
    K: PartialEq + Clone + 'static,
{
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.conditional_renders += 1);

        if !self.conditional.evaluated.get() {
            let mut ncx = self.ncx.clone();

            conditional_evaluate(&self.conditional, &mut ncx);
        }

        let (selected, owner, branch_cx) = self
            .conditional
            .current
            .borrow()
            .clone()
            .expect("evaluated conditional must have a branch");

        if let Some(nodes) = shared(&self.ncx) {
            nodes.borrow_mut().reset(owner);
        }

        let mut setup = Setup::<GpuiDirectBackend>::new(branch_cx, ());

        {
            let mut branch = self.conditional.branch.borrow_mut();

            (**branch)(selected, &mut setup)
        }
    }
}

struct LazyConditional<K> {
    conditional: Rc<ConditionalShared<K>>,
    ncx: Cx,
}

impl<K> RenderOnce for LazyConditional<K>
where
    K: PartialEq + Clone + 'static,
{
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.conditional_created += 1);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectShared, reused on every later render.
        let entity = cx.new(|_cx| ConditionalNode {
            ncx: self.ncx,
            conditional: Rc::clone(&self.conditional),
        });

        *self.conditional.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

fn conditional_materialized<K>(conditional: &Rc<ConditionalShared<K>>, ncx: Cx) -> AnyElement
where
    K: PartialEq + Clone + 'static,
{
    if let Some(entity) = conditional.entity.borrow().clone() {
        return entity.into_any_element();
    }

    ViewElement::new(LazyConditional {
        conditional: Rc::clone(conditional),
        ncx,
    })
    .into_any_element()
}

fn conditional_evaluate<K>(conditional: &ConditionalShared<K>, ncx: &mut Cx)
where
    K: PartialEq + Clone + 'static,
{
    let selected = {
        let mut select = conditional.select.borrow_mut();

        (**select)(ncx)
    };

    let reuse = conditional
        .current
        .borrow()
        .as_ref()
        .is_some_and(|(current, _, _)| *current == selected);

    if !reuse {
        if let Some((_, owner, branch_cx)) = conditional.current.borrow_mut().take() {
            #[cfg(test)]
            bump(|stats| stats.conditional_disposed += 1);

            owner.dispose(&branch_cx);
            purge_owner(&branch_cx);
        }

        let next_cx = ncx.child();

        *conditional.current.borrow_mut() = Some((selected, next_cx.owner(), next_cx));
    }

    conditional.evaluated.set(true);

    let entity = conditional.entity.borrow().clone();

    if let Some(entity) = entity {
        notify_entity(&entity);
    }
}

fn register_conditional_effect<K>(conditional: &Rc<ConditionalShared<K>>, ncx: &Cx)
where
    K: PartialEq + Clone + 'static,
{
    let conditional = Rc::clone(conditional);
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        conditional_evaluate(&conditional, ncx);
    });
}

fn attach_direct_events(
    element: Div,
    events: EventHandlers,
    ncx: &Cx,
    fallback_id: &str,
) -> AnyElement {
    let EventHandlers {
        on_click,
        on_key_down,
        on_key_up,
    } = events;

    if on_click.is_none() && on_key_down.is_none() && on_key_up.is_none() {
        return element.into_any_element();
    }

    let mut element = element.id(gpui::ElementId::Name(fallback_id.to_owned().into()));
    let runtime = ncx.runtime();

    if let Some(on_click) = on_click {
        let ncx = ncx.clone();
        let runtime = runtime.clone();
        let handler = Rc::new(RefCell::new(on_click));

        element = element.on_click(move |event, _window, _app| {
            let mut handler_cx = ncx.clone();

            (**handler.borrow_mut())(portable_click(event), &mut handler_cx);
            runtime.flush();
        });
    }

    if let Some(on_key_down) = on_key_down {
        let ncx = ncx.clone();
        let runtime = runtime.clone();
        let handler = Rc::new(RefCell::new(on_key_down));

        element = element.on_key_down(move |event, _window, _app| {
            let mut handler_cx = ncx.clone();

            (**handler.borrow_mut())(
                portable_key(KeyEventKind::Down, &event.keystroke, event.is_held),
                &mut handler_cx,
            );
            runtime.flush();
        });
    }

    if let Some(on_key_up) = on_key_up {
        let ncx = ncx.clone();
        let runtime = runtime.clone();
        let handler = Rc::new(RefCell::new(on_key_up));

        element = element.on_key_up(move |event, _window, _app| {
            let mut handler_cx = ncx.clone();

            (**handler.borrow_mut())(
                portable_key(KeyEventKind::Up, &event.keystroke, false),
                &mut handler_cx,
            );
            runtime.flush();
        });
    }

    element.into_any_element()
}

/// GPUI backend for the direct-lowering spike: `View` is a ready GPUI element.
///
/// Every constructor builds real GPUI elements immediately; there is no
/// `PortableView` shadow tree and no per-draw interpretation pass.
#[derive(Clone, Copy, Default)]
pub struct GpuiDirectBackend;

impl Backend for GpuiDirectBackend {
    type View = AnyElement;
    type NativeView = AnyElement;
    type Ambient = ();
    type Ext = ();

    const NAME: &'static str = "gpui";

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View {
        native()
    }

    fn capabilities() -> Capabilities {
        Capabilities::of(&[Capability::Inspection])
    }

    fn root(
        cx: &mut Setup<Self>,
        mut build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        build(cx)
    }

    fn container(
        cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        if spec.kind == Some(ElementKind::LineBreak) {
            return div().child("\n").into_any_element();
        }

        let mut element = div().flex();

        match base_direction(&spec) {
            Direction::Row => element = element.flex_row(),
            Direction::Column => element = element.flex_col(),
            _ => {}
        }

        if spec.kind == Some(ElementKind::Strong) {
            element = element.font_weight(gpui::FontWeight::BOLD);
        }

        if spec.kind == Some(ElementKind::Emphasis) {
            element = element.italic();
        }

        let theme = rake_theme::resolve(cx.cx());

        element = apply_style(element, &spec.style, &theme);

        for child in children {
            element = element.child(child);
        }

        let fallback = spec.id.clone().unwrap_or_else(|| spec.location.display());

        attach_direct_events(element, events, cx.cx(), &fallback)
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        div().child(text.to_owned()).into_any_element()
    }

    fn bound_text(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        let ncx = cx.cx().clone();
        let compute: Box<dyn FnMut(&mut Cx) -> String> = Box::new(compute);

        if let Some(nodes) = shared(cx.cx()) {
            let mut nodes = nodes.borrow_mut();
            let key = nodes.key(ncx.owner());

            if let Some(slot) = nodes
                .slots
                .get(&key)
                .and_then(|slot| slot.downcast_ref::<Rc<BoundTextSlot>>())
                .cloned()
            {
                *slot.compute.borrow_mut() = compute;

                return bound_text_materialized(&slot, ncx);
            }

            let slot = Rc::new(BoundTextSlot {
                entity: RefCell::new(None),
                compute: Rc::new(RefCell::new(compute)),
            });

            nodes.slots.insert(key, Box::new(slot.clone()));

            register_bound_text_effect(&slot, &ncx);

            return ViewElement::new(LazyBoundText { slot, ncx }).into_any_element();
        }

        let slot = Rc::new(BoundTextSlot {
            entity: RefCell::new(None),
            compute: Rc::new(RefCell::new(compute)),
        });

        register_bound_text_effect(&slot, &ncx);

        ViewElement::new(LazyBoundText { slot, ncx }).into_any_element()
    }

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        on_click: impl FnMut(ClickEvent, &mut Cx) + 'static,
        _ext: Self::Ext,
    ) -> Self::View {
        let ncx = cx.cx().clone();
        let runtime = ncx.runtime();

        let handler: Rc<RefCell<ClickCompute>> = Rc::new(RefCell::new(Box::new(on_click)));

        let id = spec.id.clone().unwrap_or_else(|| spec.label.clone());

        let mut element = div().child(spec.label).cursor_pointer();

        let theme = rake_theme::resolve(cx.cx());

        element = apply_style(element, &spec.style, &theme);

        element
            .id(gpui::ElementId::Name(id.into()))
            .on_click(move |event, _window, _app| {
                let mut handler_cx = ncx.clone();

                (**handler.borrow_mut())(portable_click(event), &mut handler_cx);
                runtime.flush();
            })
            .into_any_element()
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: Clone + 'static,
        K: Eq + Hash + Clone + 'static,
    {
        let ncx = cx.cx().clone();
        let items: ItemsCompute<T> = Box::new(items);
        let key: KeyCompute<T, K> = Box::new(key);
        let row: RowCompute<T> = Box::new(row);

        if let Some(nodes) = shared(cx.cx()) {
            let mut nodes = nodes.borrow_mut();
            let slot_key = nodes.key(ncx.owner());

            if let Some(existing) = nodes
                .slots
                .get(&slot_key)
                .and_then(|slot| slot.downcast_ref::<Rc<KeyedShared<T, K>>>())
                .cloned()
            {
                *existing.items.borrow_mut() = items;
                *existing.key.borrow_mut() = key;
                *existing.row.borrow_mut() = row;

                return keyed_materialized(&existing, ncx);
            }

            let keyed = Rc::new(KeyedShared {
                entity: RefCell::new(None),
                items: Rc::new(RefCell::new(items)),
                key: Rc::new(RefCell::new(key)),
                row: Rc::new(RefCell::new(row)),
                state: RefCell::new(keyed_state()),
            });

            nodes.slots.insert(slot_key, Box::new(keyed.clone()));

            register_keyed_effect(&keyed, &ncx);

            return ViewElement::new(LazyKeyedRows { keyed, ncx }).into_any_element();
        }

        let keyed = Rc::new(KeyedShared {
            entity: RefCell::new(None),
            items: Rc::new(RefCell::new(items)),
            key: Rc::new(RefCell::new(key)),
            row: Rc::new(RefCell::new(row)),
            state: RefCell::new(keyed_state()),
        });

        register_keyed_effect(&keyed, &ncx);

        ViewElement::new(LazyKeyedRows { keyed, ncx }).into_any_element()
    }

    fn conditional<K>(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        select: impl FnMut(&mut Cx) -> K + 'static,
        branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        K: PartialEq + Clone + 'static,
    {
        let ncx = cx.cx().clone();
        let select: SelectCompute<K> = Box::new(select);
        let branch: BranchCompute<K> = Box::new(branch);

        if let Some(nodes) = shared(cx.cx()) {
            let mut nodes = nodes.borrow_mut();
            let slot_key = nodes.key(ncx.owner());

            if let Some(existing) = nodes
                .slots
                .get(&slot_key)
                .and_then(|slot| slot.downcast_ref::<Rc<ConditionalShared<K>>>())
                .cloned()
            {
                *existing.select.borrow_mut() = select;
                *existing.branch.borrow_mut() = branch;

                return conditional_materialized(&existing, ncx);
            }

            let conditional = Rc::new(ConditionalShared {
                entity: RefCell::new(None),
                select: Rc::new(RefCell::new(select)),
                branch: Rc::new(RefCell::new(branch)),
                current: RefCell::new(None),
                evaluated: Cell::new(false),
            });

            nodes.slots.insert(slot_key, Box::new(conditional.clone()));

            register_conditional_effect(&conditional, &ncx);

            return ViewElement::new(LazyConditional { conditional, ncx }).into_any_element();
        }

        let conditional = Rc::new(ConditionalShared {
            entity: RefCell::new(None),
            select: Rc::new(RefCell::new(select)),
            branch: Rc::new(RefCell::new(branch)),
            current: RefCell::new(None),
            evaluated: Cell::new(false),
        });

        register_conditional_effect(&conditional, &ncx);

        ViewElement::new(LazyConditional { conditional, ncx }).into_any_element()
    }
}

/// GPUI root entity for a direct-lowered view.
///
/// [`Render::render`] re-runs the construction closure on every invalidation.
/// The `(owner, ordinal)` registry inside [`DirectShared`] makes repeated
/// construction idempotent: reactive nodes reuse their entities, keyed and
/// conditional owners persist, and per-owner ordinals reset before each pass.
pub struct DirectRoot {
    ncx: Cx,
    build: DirectBuild,
    #[cfg(test)]
    render_count: usize,
}

impl DirectRoot {
    /// Creates a root that rebuilds `build` on each draw.
    ///
    /// Provides the shared node registry on `ncx` when the caller has not.
    pub fn new(
        mut ncx: Cx,
        build: impl Fn(&mut Setup<GpuiDirectBackend>) -> AnyElement + 'static,
    ) -> Self {
        if shared(&ncx).is_none() {
            ncx.provide(Rc::new(RefCell::new(DirectShared::default())));
        }

        Self {
            ncx,
            build: Rc::new(build),
            #[cfg(test)]
            render_count: 0,
        }
    }

    #[cfg(test)]
    fn render_count(&self) -> usize {
        self.render_count
    }
}

impl Render for DirectRoot {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count += 1;
        }

        if let Some(nodes) = shared(&self.ncx) {
            nodes.borrow_mut().reset(self.ncx.owner());
        }

        let mut setup = Setup::<GpuiDirectBackend>::new(self.ncx.clone(), ());

        (self.build)(&mut setup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portable::GpuiHooks;
    use portable_counter::direct_leaf_setup;

    #[gpui::test]
    fn direct_leaf_builds_and_updates(cx: &mut gpui::TestAppContext) {
        reset_direct_stats();

        let (ncx, leaf) = cx.update(|app| {
            install_direct_app(app.to_async());

            let (runtime, _handle) = GpuiHooks::new(app).runtime_with_handle();
            let ncx = runtime.root_cx();
            let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ());
            let leaf = direct_leaf_setup(&mut setup);

            (ncx, leaf)
        });

        let leaf_for_view = leaf.clone();
        let root_ncx = ncx.clone();

        let (root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(root_ncx, move |setup| leaf_for_view.view(setup))
        });

        cx.run_until_parked();

        let stats = direct_stats();

        assert!(stats.bound_text_renders > 0, "bound text never rendered");
        assert!(stats.keyed_rows_rendered > 0, "keyed rows never rendered");
        assert!(stats.keyed_rows_built >= 3, "expected initial row builds");
        assert!(stats.conditional_renders >= 1, "expected a branch render");

        let before_text = direct_stats().bound_text_renders;

        leaf.count.set(&ncx, 5);
        cx.run_until_parked();

        assert!(
            direct_stats().bound_text_renders > before_text,
            "bound text did not re-render after a signal write"
        );
        assert_eq!(
            direct_stats().conditional_disposed,
            1,
            "parity flip should dispose the old branch owner once"
        );

        // Append one keyed row: keys 1–3 retain their owners, key 4 is new.
        let before = direct_stats();

        leaf.rows.set(&ncx, vec![1, 2, 3, 4]);
        cx.run_until_parked();

        let after = direct_stats();
        let rendered_delta = after.keyed_rows_rendered - before.keyed_rows_rendered;

        assert!(rendered_delta > 0, "keyed rows did not redraw");
        assert_eq!(
            after.keyed_rows_disposed, before.keyed_rows_disposed,
            "retained keys must not dispose owners"
        );
        assert_eq!(
            after.keyed_rows_built - before.keyed_rows_built,
            rendered_delta * 4,
            "each keyed render reconstructs every row view"
        );

        // Remove three keyed rows: exactly three owners dispose.
        let before = direct_stats();

        leaf.rows.set(&ncx, vec![4]);
        cx.run_until_parked();

        assert_eq!(
            direct_stats().keyed_rows_disposed - before.keyed_rows_disposed,
            3,
            "removing three keyed rows should dispose three owners"
        );

        // GPUI marks ancestor views dirty on child notify, so the root
        // rebuilds its element tree on every invalidation; construction must
        // stay idempotent — retained owners and entities are reused, not
        // disposed and recreated, so no node renders or disposals happen.
        let before_rebuild = direct_stats();

        cx.update(|_window, app| {
            root.update(app, |_, cx| cx.notify());
        });
        cx.run_until_parked();

        assert!(
            cx.read(|cx| root.read(cx).render_count()) > 1,
            "forced invalidation should rebuild the root"
        );

        let after_rebuild = direct_stats();

        assert_eq!(
            after_rebuild.bound_text_created, before_rebuild.bound_text_created,
            "root rebuild must reuse bound text entities"
        );
        assert_eq!(
            after_rebuild.keyed_created, before_rebuild.keyed_created,
            "root rebuild must reuse the keyed rows entity"
        );
        assert_eq!(
            after_rebuild.conditional_created, before_rebuild.conditional_created,
            "root rebuild must reuse the conditional entity"
        );
        assert_eq!(
            after_rebuild.keyed_rows_disposed, before_rebuild.keyed_rows_disposed,
            "root rebuild must retain row owners"
        );
        assert_eq!(
            after_rebuild.conditional_disposed, before_rebuild.conditional_disposed,
            "root rebuild must retain the branch owner"
        );
    }
}
