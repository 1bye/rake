//! Direct backend-generic lowering for GPUI.
//!
//! [`GpuiDirectBackend`] implements [`Backend`] with `View = AnyElement`: every
//! constructor emits real GPUI elements during construction, with no retained
//! tree in between. `docs/rfcs/direct-view-lowering.md` describes the design.
//!
//! Keyed lists and conditionals materialize as small GPUI entities; computed
//! text is a plain element. A neutral effect recomputes dependencies and pushes
//! a notify thunk onto the ambient dirty sink, naming the node's entity or the
//! view that drew the text; whoever ran `runtime.flush()` drains the sink with
//! `&mut App` (event handlers directly, `GpuiHooks::schedule_flush` through
//! `AsyncApp::update`). Stateless nodes (containers, text, buttons) are plain
//! elements and redraw for free when an ancestor entity invalidates.
//!
//! Construction is idempotent across re-renders through [`DirectNodes`], a
//! per-tree registry keyed by `(OwnerId, SourceLocation, occurrence)`:
//! `bound_text`, `keyed`, and `conditional` reuse their slot on the next
//! pass, refresh their closures, and skip re-registering effects. Occurrence
//! counters reset whenever an owner's construction-pass serial changes, so a
//! `view!` helper invoked twice under one owner keeps independent state;
//! debug builds warn on repeated occurrences because they are only stable
//! under an explicit [`Setup::scope`]. Entries are purged when their owner is
//! disposed — keyed/conditional nodes purge row/branch owners explicitly,
//! [`Backend::owners_disposed`] covers pass-swept scopes, and [`DirectRoot`]
//! clears the whole map on release.
//!
//! # Ownership
//!
//! The host of a tree owns both its [`GpuiAmbient`] and, through a [`Cx`], its
//! runtime: a [`DirectRoot::new`] entity, a
//! [`setup`](crate::portable::gpui::setup) entity, or a caller of
//! [`Backend::root`] that keeps the ambient it passed in. The registry, the
//! entities it retains and the effects in the runtime never own the ambient or
//! each other in a cycle, so dropping the host frees all of them.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{Rc, Weak};

use gpui::{
    AnyElement, App, AsyncApp, Bounds, Context, Div, Element, ElementId, Entity, EntityId,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Render, RenderOnce,
    SharedString, Stateful, ViewElement, Window, accesskit, div, prelude::*,
};

use rake_reactive::{Cx, Owner, OwnerId, Runtime, Signal};

use rake_view_core::portable::{
    Backend, ButtonSpec, Capabilities, Capability, ContainerSpec, Direction, ElementKind,
    EventHandlers, KeyedItem, ListLayout, Overflow, SemanticValues, Semantics, Setup,
    SourceLocation, Style, StyleProperty, TextInputSpec, warn_unsupported,
};

use crate::inspection;
// The builders are trait methods when inspection is compiled out.
#[cfg(not(feature = "devtools"))]
use crate::inspection::InspectElement as _;

use super::portable::{
    DirtySink, DirtyThunk, accesskit_role, apply_semantics, apply_style, apply_variants,
    enable_tab_navigation,
};

mod events;
mod input;
mod text;

pub(crate) use events::{Dispatch, add_events, listen, observe_focus};
pub(crate) use text::{MarkupText, TextBody, TextKey};

/// Per-node extension payload built from `gpui:`-namespaced attributes.
///
/// Attribute parsing lands with the view-selector step; the payload is empty
/// until then.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuiNodeExt;

/// The retained nodes of one markup location under one owner.
///
/// Slots are indexed by occurrence: the n-th construction of a location in an
/// owner's pass reuses the n-th slot.
#[derive(Default)]
struct Site {
    occurrences: usize,
    /// The first occurrence's slot, apart from the others because almost every
    /// site has only one.
    first: Option<Rc<dyn Any>>,
    rest: Vec<Rc<dyn Any>>,
}

impl Site {
    fn slot(&self, occurrence: usize) -> Option<&Rc<dyn Any>> {
        match occurrence.checked_sub(1) {
            None => self.first.as_ref(),
            Some(index) => self.rest.get(index),
        }
    }

    fn retain(&mut self, occurrence: usize, slot: Rc<dyn Any>) {
        match occurrence.checked_sub(1) {
            None => self.first = Some(slot),
            Some(index) => match self.rest.get_mut(index) {
                Some(existing) => *existing = slot,
                None => self.rest.push(slot),
            },
        }
    }
}

/// Per-owner registry state: the construction-pass serial last seen and the
/// nodes built at each markup location.
#[derive(Default)]
struct OwnerNodes {
    serial: u64,
    sites: HashMap<SourceLocation, Site>,
}

/// Identifies one reactive node: owner identity, markup location, and the
/// occurrence of that location within the owner's current pass.
#[derive(Clone, Copy)]
struct NodeKey<'a> {
    owner: OwnerId,
    location: &'a SourceLocation,
    occurrence: usize,
}

/// Registry state removed by a purge or sweep.
///
/// Slots own entities and user closures, so callers drop this after releasing
/// their borrow of [`DirectNodes`].
#[derive(Default)]
#[must_use]
struct Purged {
    _nodes: Vec<OwnerNodes>,
    _roots: Vec<DirectBuild>,
}

/// Per-tree registry of retained reactive nodes for one direct-lowered view.
#[derive(Default)]
pub struct DirectNodes {
    owners: HashMap<OwnerId, OwnerNodes>,
    /// The markup of each [`Backend::root`] call, by owner. Calling `root`
    /// again refreshes it, so a component instance that re-runs `instantiate`
    /// on every parent pass keeps one entry.
    roots: HashMap<OwnerId, DirectBuild>,
    /// Set when an owner subtree was disposed, so entries of its descendants
    /// remain to be swept.
    stale: bool,
    /// The accessibility nodes of the elements built since the log was
    /// started, when it was.
    accessibility: Option<Vec<accesskit::Node>>,
}

impl DirectNodes {
    /// Returns the key for the next occurrence of `location` under `owner` in
    /// the current construction pass, with the node retained under it.
    ///
    /// Occurrence counters reset when the owner's construction-pass serial
    /// changes, keeping keys stable across rebuilds. Debug builds warn on a
    /// repeated occurrence: that pattern is correct only for a fixed call
    /// order and should use [`Setup::scope`] when calls are conditional.
    fn next<'a, S: 'static>(
        &mut self,
        owner: OwnerId,
        location: &'a SourceLocation,
        ncx: &Cx,
    ) -> (NodeKey<'a>, Option<Rc<S>>) {
        let serial = ncx.pass_serial();
        let nodes = self.owners.entry(owner).or_default();

        if nodes.serial != serial {
            nodes.serial = serial;

            for site in nodes.sites.values_mut() {
                site.occurrences = 0;
            }
        }

        // Look up by reference first: the location owns its file name, so
        // cloning it on every pass would allocate.
        let (occurrence, existing) = match nodes.sites.get_mut(location) {
            Some(site) => {
                let occurrence = site.occurrences;

                site.occurrences += 1;

                let existing = site
                    .slot(occurrence)
                    .and_then(|slot| Rc::clone(slot).downcast::<S>().ok());

                (occurrence, existing)
            }
            None => {
                nodes.sites.insert(
                    location.clone(),
                    Site {
                        occurrences: 1,
                        ..Site::default()
                    },
                );

                (0, None)
            }
        };

        if occurrence > 0 && cfg!(debug_assertions) {
            warn_unsupported(
                GpuiDirectBackend::NAME,
                "repeated-node-occurrence",
                location,
            );
        }

        let key = NodeKey {
            owner,
            location,
            occurrence,
        };

        (key, existing)
    }

    /// Retains `slot` under a key returned by [`Self::next`].
    fn insert(&mut self, key: NodeKey<'_>, slot: Rc<dyn Any>) {
        let Some(site) = self
            .owners
            .get_mut(&key.owner)
            .and_then(|nodes| nodes.sites.get_mut(key.location))
        else {
            return;
        };

        site.retain(key.occurrence, slot);
    }

    /// Drops every registry entry owned by `owner` and marks its descendants'
    /// entries for [`Self::sweep`].
    /// Adds the node GPUI would build for `element`, while a test collects them.
    fn record_accessibility(&mut self, element: &impl Element, disabled: bool) {
        let Some(log) = self.accessibility.as_mut() else {
            return;
        };

        let Some(role) = element.a11y_role() else {
            return;
        };

        let mut node = accesskit::Node::new(role);

        element.write_a11y_info(&mut node);

        if disabled {
            node.set_disabled();
        }

        log.push(node);
    }

    fn purge_owner(&mut self, owner: OwnerId) -> Purged {
        self.stale = true;

        Purged {
            _nodes: self.owners.remove(&owner).into_iter().collect(),
            _roots: self.roots.remove(&owner).into_iter().collect(),
        }
    }

    /// Drops the entries of every disposed owner.
    ///
    /// Disposing an owner disposes its descendants, such as a component inside
    /// a removed row, without naming them to the backend. One sweep per draw
    /// keeps that linear in the registry size however many owners were purged.
    fn sweep(&mut self, ncx: &Cx) -> Purged {
        if !std::mem::take(&mut self.stale) {
            return Purged::default();
        }

        Purged {
            _nodes: self
                .owners
                .extract_if(|owner, _| !owner.is_alive(ncx))
                .map(|(_, nodes)| nodes)
                .collect(),
            _roots: self
                .roots
                .extract_if(|owner, _| !owner.is_alive(ncx))
                .map(|(_, root)| root)
                .collect(),
        }
    }

    /// Drops the whole registry; called when the root entity is released.
    fn clear(&mut self) -> Purged {
        self.stale = false;

        Purged {
            _nodes: std::mem::take(&mut self.owners).into_values().collect(),
            _roots: std::mem::take(&mut self.roots).into_values().collect(),
        }
    }

    #[cfg(test)]
    fn slots(&self) -> impl Iterator<Item = &dyn Any> {
        self.owners
            .values()
            .flat_map(|nodes| nodes.sites.values())
            .flat_map(|site| site.first.iter().chain(&site.rest))
            .map(|slot| &**slot)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots().count()
    }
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

/// Backend services shared by every node of one direct-lowered view.
///
/// `Clone` shares the node registry and dirty sink; each mounted tree gets
/// its own ambient from [`super::portable::GpuiHooks::ambient`] or
/// [`GpuiAmbient::new`]. The ambient owns the retained nodes: keep it for as
/// long as the view is shown.
#[derive(Clone)]
pub struct GpuiAmbient {
    app: AsyncApp,
    nodes: Rc<RefCell<DirectNodes>>,
    dirty: Rc<RefCell<Vec<DirtyThunk>>>,
}

impl GpuiAmbient {
    /// Creates ambient services unbound to any hook scheduler.
    ///
    /// Dirty thunks pushed by effects are drained by [`Self::drain_dirty`],
    /// event handlers built by this backend, or [`Self::flush`]. Prefer
    /// [`super::portable::GpuiHooks::ambient`] so scheduled flushes drain the
    /// sink automatically.
    pub fn new(app: AsyncApp) -> Self {
        Self {
            app,
            nodes: Rc::new(RefCell::new(DirectNodes::default())),
            dirty: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub(crate) fn with_sink(app: AsyncApp, sinks: &Rc<RefCell<Vec<DirtySink>>>) -> Self {
        let ambient = Self::new(app);

        sinks.borrow_mut().push(Rc::downgrade(&ambient.dirty));

        ambient
    }

    /// A handle for state that the registry or the runtime retains.
    pub(crate) fn downgrade(&self) -> WeakAmbient {
        WeakAmbient {
            app: self.app.clone(),
            nodes: Rc::downgrade(&self.nodes),
            dirty: Rc::downgrade(&self.dirty),
        }
    }

    /// Records the accessibility node of every element built from now on.
    ///
    /// GPUI builds its accessibility tree only for a platform that asks, which
    /// headless windows cannot, so conformance tests read the elements.
    #[doc(hidden)]
    pub fn start_accessibility_log(&self) {
        self.nodes.borrow_mut().accessibility = Some(Vec::new());
    }

    /// The nodes recorded since the log was last started.
    #[doc(hidden)]
    pub fn take_accessibility_log(&self) -> Vec<accesskit::Node> {
        self.nodes
            .borrow_mut()
            .accessibility
            .take()
            .unwrap_or_default()
    }

    pub(crate) fn log_accessibility(&self, element: &Stateful<Div>, disabled: bool) {
        self.nodes
            .borrow_mut()
            .record_accessibility(element, disabled);
    }

    /// Where a text records its node, which it only builds once laid out.
    fn text_log(&self) -> Option<Rc<RefCell<DirectNodes>>> {
        let logging = self.nodes.borrow().accessibility.is_some();

        logging.then(|| Rc::clone(&self.nodes))
    }

    /// Logs a text field. Its node is built by the field itself, so this one is
    /// made from what the field was given.
    fn log_field(&self, label: Option<SharedString>, disabled: bool) {
        let mut nodes = self.nodes.borrow_mut();

        let Some(log) = nodes.accessibility.as_mut() else {
            return;
        };

        let mut node = accesskit::Node::new(accesskit::Role::TextInput);

        if let Some(label) = label {
            node.set_label(label.to_string());
        }

        if disabled {
            node.set_disabled();
        }

        log.push(node);
    }

    /// The app handle for scheduling work outside construction.
    pub fn app(&self) -> AsyncApp {
        self.app.clone()
    }

    /// Runs pending dirty thunks with `app`.
    pub fn drain_dirty(&self, app: &mut App) {
        for thunk in std::mem::take(&mut *self.dirty.borrow_mut()) {
            thunk(app);
        }
    }

    /// Flushes the neutral runtime, then drains pending GPUI notifications.
    pub fn flush(&self, runtime: &Runtime) {
        runtime.flush();
        self.app.update(|app| self.drain_dirty(app));
    }

    /// Schedules a re-render of `entity` for the next drain.
    pub(crate) fn notify(&self, entity: EntityId) {
        self.dirty
            .borrow_mut()
            .push(Rc::new(move |app| app.notify(entity)));
    }

    /// Drops the nodes of owners disposed since the last sweep.
    pub(crate) fn sweep(&self, ncx: &Cx) {
        let purged = self.nodes.borrow_mut().sweep(ncx);

        drop(purged);
    }

    /// Drops every retained node.
    pub(crate) fn clear(&self) {
        let purged = self.nodes.borrow_mut().clear();

        drop(purged);
    }

    #[cfg(test)]
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.borrow().len()
    }

    #[cfg(test)]
    pub(crate) fn root_count(&self) -> usize {
        self.nodes.borrow().roots.len()
    }
}

/// A [`GpuiAmbient`] that does not keep its tree alive.
///
/// Everything the registry or the runtime retains holds one of these; a strong
/// ambient there would be part of the registry it owns.
#[derive(Clone)]
pub(crate) struct WeakAmbient {
    app: AsyncApp,
    nodes: Weak<RefCell<DirectNodes>>,
    dirty: Weak<RefCell<Vec<DirtyThunk>>>,
}

impl WeakAmbient {
    /// Returns the ambient while the tree's host still owns it.
    pub(crate) fn upgrade(&self) -> Option<GpuiAmbient> {
        Some(GpuiAmbient {
            app: self.app.clone(),
            nodes: self.nodes.upgrade()?,
            dirty: self.dirty.upgrade()?,
        })
    }
}

type TextCompute = RefCell<Box<dyn FnMut(&mut Cx) -> String>>;
type ItemsCompute<T> = Box<dyn FnMut(&mut Cx) -> Vec<T>>;
type KeyCompute<T, K> = Box<dyn Fn(&T) -> K>;
type RowCompute<T> = Box<dyn FnMut(T, &mut Setup<GpuiDirectBackend>) -> AnyElement>;
type SelectCompute<K> = Box<dyn FnMut(&mut Cx) -> K>;
type BranchCompute<K> = Box<dyn FnMut(K, &mut Setup<GpuiDirectBackend>) -> AnyElement>;
type DirectBuildFn = Box<dyn FnMut(&mut Setup<GpuiDirectBackend>) -> AnyElement>;
type DirectBuild = Rc<RefCell<DirectBuildFn>>;

struct BoundTextSlot {
    /// The view that drew the node last, which a change redraws.
    view: Cell<Option<EntityId>>,
    compute: TextCompute,
    /// The text of the node's last draw.
    drawn: RefCell<Option<String>>,
    /// Kept for the inspector, so only when one is compiled in.
    location: Option<SourceLocation>,
    #[cfg(test)]
    effect_runs: Rc<Cell<u32>>,
}

/// A computed text node.
///
/// It needs no entity of its own: no view here is cached, so notifying the view
/// that drew the text redraws exactly what notifying one below it would.
struct BoundText {
    slot: Rc<BoundTextSlot>,
    ncx: Cx,
    log: Option<Rc<RefCell<DirectNodes>>>,
}

/// What a [`BoundText`] draws. Only the inspector needs a boundary around the
/// text; a second element layer would cost every other build a dispatch node.
enum BoundTextBody {
    Text(MarkupText, TextBody),
    Inspected(AnyElement),
}

impl IntoElement for BoundText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for BoundText {
    type RequestLayoutState = BoundTextBody;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        #[cfg(test)]
        bump(|stats| stats.bound_text_renders += 1);

        self.slot.view.set(Some(window.current_view()));

        let text = {
            let mut compute = self.slot.compute.borrow_mut();

            (**compute)(&mut self.ncx)
        };

        // `clone_from` reuses the buffer, so later draws do not allocate.
        match &mut *self.slot.drawn.borrow_mut() {
            Some(drawn) => drawn.clone_from(&text),
            drawn => *drawn = Some(text.clone()),
        }

        // The slot outlives its draws, so its address names the text.
        let key = TextKey::Computed(Rc::as_ptr(&self.slot).addr());
        let mut text = MarkupText::new(SharedString::from(text), key, self.log.clone());

        match &self.slot.location {
            // Not erased first: the inspector reads text from the text element.
            Some(location) => {
                let mut element = boundary(text, None, location);
                let layout_id = element.request_layout(window, cx);

                (layout_id, BoundTextBody::Inspected(element))
            }
            None => {
                let (layout_id, body) = text.request_layout(id, inspector_id, window, cx);

                (layout_id, BoundTextBody::Text(text, body))
            }
        }
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match body {
            BoundTextBody::Text(text, body) => {
                text.prepaint(id, inspector_id, bounds, body, window, cx);
            }
            BoundTextBody::Inspected(element) => {
                element.prepaint(window, cx);
            }
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match body {
            BoundTextBody::Text(text, body) => {
                text.paint(id, inspector_id, bounds, body, prepaint, window, cx);
            }
            BoundTextBody::Inspected(element) => element.paint(window, cx),
        }
    }
}

fn bound_text_materialized(slot: &Rc<BoundTextSlot>, ncx: Cx, ambient: &GpuiAmbient) -> AnyElement {
    BoundText {
        slot: Rc::clone(slot),
        ncx,
        log: ambient.text_log(),
    }
    .into_any_element()
}

/// A fixed string of markup, reported to the inspector where it was written.
pub(crate) fn markup_text(
    cx: &mut Setup<GpuiDirectBackend>,
    text: SharedString,
    location: &SourceLocation,
) -> AnyElement {
    // Not erased first: the inspector reads text from the text element.
    boundary(MarkupText::written(cx, text, location), None, location)
}

/// Reports one markup text to the inspector, under its authored `id` and at
/// its authored location. Without devtools this only erases the type.
fn boundary(
    element: impl IntoElement,
    id: Option<String>,
    location: &SourceLocation,
) -> AnyElement {
    let element = inspection::inspect(element)
        .authored_at(&location.file, location.line, location.column)
        .markup_text();

    match id {
        Some(id) => element.semantic_id(id).into_any_element(),
        None => element.into_any_element(),
    }
}

/// What the markup says about one container or control, for the inspector.
/// Without devtools it holds nothing.
#[doc(hidden)]
pub struct Described {
    #[cfg(feature = "devtools")]
    markup: inspection::Markup,
    #[cfg(feature = "devtools")]
    style: Option<gpui::StyleRefinement>,
    #[cfg(feature = "devtools")]
    id: Option<String>,
    #[cfg(feature = "devtools")]
    location: SourceLocation,
}

#[cfg(feature = "devtools")]
impl Described {
    /// `handlers` are the events' markup names, such as `on:click`.
    pub(crate) fn new(
        kind: Option<ElementKind>,
        id: Option<&str>,
        class: Option<&str>,
        style: &Style,
        handlers: impl IntoIterator<Item = &'static str>,
        location: &SourceLocation,
    ) -> Self {
        let tag = markup_tag(kind);

        let class = class.map(|class| {
            let written = style.items.first().map_or(location, |item| &item.location);

            let source = inspection::SourceLocation {
                file: written.file.to_string(),
                line: written.line,
                column: written.column,
            };

            (class, source)
        });

        let handlers = handlers
            .into_iter()
            .map(|name| {
                name.strip_prefix("on:")
                    .or_else(|| name.strip_prefix("gpui:on-"))
                    .unwrap_or(name)
            })
            .collect();

        Self {
            markup: inspection::Markup::new(&tag, class, handlers),
            style: None,
            id: id.map(str::to_owned),
            location: location.clone(),
        }
    }

    /// Keeps the style `element` was built with.
    pub fn styled(mut self, element: &mut impl Styled) -> Self {
        self.style = Some(element.style().clone());

        self
    }

    /// Reports `element` to the inspector as this markup.
    pub fn report(self, element: impl IntoElement) -> AnyElement {
        let element = inspection::inspect(element)
            .authored_at(
                &self.location.file,
                self.location.line,
                self.location.column,
            )
            .markup(self.markup, self.style);

        match self.id {
            Some(id) => element.semantic_id(id).into_any_element(),
            None => element.into_any_element(),
        }
    }
}

#[cfg(not(feature = "devtools"))]
impl Described {
    #[inline(always)]
    pub(crate) fn new(
        _: Option<ElementKind>,
        _: Option<&str>,
        _: Option<&str>,
        _: &Style,
        _: impl IntoIterator<Item = &'static str>,
        _: &SourceLocation,
    ) -> Self {
        Self {}
    }

    /// Returns itself: no style is kept.
    #[inline(always)]
    pub fn styled(self, _: &mut impl Styled) -> Self {
        self
    }

    /// Only erases the element's type.
    #[inline(always)]
    pub fn report(self, element: impl IntoElement) -> AnyElement {
        element.into_any_element()
    }
}

/// The tag an element was written as.
#[cfg(feature = "devtools")]
fn markup_tag(kind: Option<ElementKind>) -> String {
    let tag = match kind {
        None | Some(ElementKind::Div) => "div",
        Some(ElementKind::Section) => "section",
        Some(ElementKind::Article) => "article",
        Some(ElementKind::List) => "ul",
        Some(ElementKind::ListItem) => "li",
        Some(ElementKind::Paragraph) => "p",
        Some(ElementKind::Heading(level)) => return format!("h{level}"),
        Some(ElementKind::Span) => "span",
        Some(ElementKind::Strong) => "strong",
        Some(ElementKind::Emphasis) => "em",
        Some(ElementKind::LineBreak) => "br",
        Some(ElementKind::Button) => "button",
        Some(ElementKind::TextInput) => "input",
        Some(ElementKind::TextArea) => "textarea",
        Some(ElementKind::Nav) => "nav",
        Some(ElementKind::Header) => "header",
        Some(ElementKind::Footer) => "footer",
        Some(ElementKind::Main) => "main",
        Some(ElementKind::Aside) => "aside",
    };

    tag.to_owned()
}

/// Whether the element scrolls its content. GPUI keeps the offset by element
/// id, so such an element needs one even when nothing else does.
fn scrolls(spec: &ContainerSpec) -> bool {
    spec.style.items.iter().any(|item| {
        matches!(
            item.property,
            StyleProperty::Overflow(Overflow::Scroll)
                | StyleProperty::OverflowX(Overflow::Scroll)
                | StyleProperty::OverflowY(Overflow::Scroll)
        )
    })
}

fn schedule_notify<V: 'static>(ambient: &GpuiAmbient, entity: Entity<V>) {
    ambient.dirty.borrow_mut().push(Rc::new(move |app| {
        entity.update(app, |_, cx| cx.notify());
    }));
}

/// Advances when the item of the enclosing keyed row does.
///
/// Node closures capture row items by value, so an effect cannot see them
/// change. Effects inside a row read this to run again, and to track what
/// their refreshed closure reads.
#[derive(Clone, Copy)]
struct RowRevision(Signal<u64>);

/// Reads the revision of the enclosing row, zero outside a keyed list.
/// Inside an effect this subscribes it.
fn row_revision(cx: &Cx) -> u64 {
    cx.context::<RowRevision>()
        .map_or(0, |RowRevision(revision)| revision.get(cx))
}

fn register_bound_text_effect(slot: &Rc<BoundTextSlot>, ncx: &Cx, ambient: &GpuiAmbient) {
    // The registry owns the slot; the effect only follows it.
    let slot = Rc::downgrade(slot);
    let ambient = ambient.downgrade();
    let mut effect_cx = ncx.clone();

    let mut first_run = true;

    effect_cx.effect(move |ncx| {
        let Some(slot) = slot.upgrade() else {
            return;
        };

        #[cfg(test)]
        slot.effect_runs.set(slot.effect_runs.get() + 1);

        row_revision(ncx);

        // Recompute to (re)track reactive dependencies.
        let text = {
            let mut compute = slot.compute.borrow_mut();

            (**compute)(ncx)
        };

        // The first run only subscribes: it normally follows the draw that
        // mounted the node, and notifying would redraw the whole window for
        // text that is already on screen. A value written in between differs.
        if std::mem::take(&mut first_run) && slot.drawn.borrow().as_deref() == Some(&*text) {
            return;
        }

        if let Some(view) = slot.view.get()
            && let Some(ambient) = ambient.upgrade()
        {
            ambient.notify(view);
        }
    });
}

struct SemanticsSlot {
    semantics: RefCell<Semantics>,
    /// The values of the element's last draw.
    drawn: RefCell<SemanticValues>,
}

/// The names and states of the element being built at `location`.
///
/// Draws are not tracked, so computed values get an effect that redraws the
/// windows when they change. The direct backend does not know which entity
/// draws an element.
fn semantic_values(
    cx: &mut Setup<GpuiDirectBackend>,
    semantics: &Semantics,
    location: &SourceLocation,
) -> SemanticValues {
    let mut ncx = cx.cx().clone();
    let values = semantics.values(&mut ncx);

    if !semantics.is_reactive() {
        return values;
    }

    let ambient = cx.ambient().clone();

    // Apart from the other nodes built at this location.
    let mut location = location.clone();

    location.file.to_mut().push_str("#semantics");

    let (key, existing) =
        ambient
            .nodes
            .borrow_mut()
            .next::<SemanticsSlot>(ncx.owner().id(), &location, &ncx);

    if let Some(slot) = existing {
        *slot.semantics.borrow_mut() = semantics.clone();
        *slot.drawn.borrow_mut() = values.clone();

        return values;
    }

    let slot = Rc::new(SemanticsSlot {
        semantics: RefCell::new(semantics.clone()),
        drawn: RefCell::new(values.clone()),
    });

    ambient.nodes.borrow_mut().insert(key, slot.clone());

    register_semantics_effect(&slot, &ncx, &ambient);

    values
}

fn register_semantics_effect(slot: &Rc<SemanticsSlot>, ncx: &Cx, ambient: &GpuiAmbient) {
    // The registry owns the slot; the effect only follows it.
    let slot = Rc::downgrade(slot);
    let ambient = ambient.downgrade();
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        let Some(slot) = slot.upgrade() else {
            return;
        };

        row_revision(ncx);

        let semantics = slot.semantics.borrow().clone();
        let values = semantics.values(ncx);

        if *slot.drawn.borrow() != values
            && let Some(ambient) = ambient.upgrade()
        {
            ambient
                .dirty
                .borrow_mut()
                .push(Rc::new(App::refresh_windows));
        }
    });
}

/// The GPUI id of an element that keeps interaction state.
///
/// Markup in a component or a row is built once per owner at one location, so
/// ids carry the owner: elements sharing an id would share focus and hover.
fn element_id(
    cx: &mut Setup<GpuiDirectBackend>,
    authored: Option<String>,
    location: &SourceLocation,
) -> ElementId {
    let in_row = cx.cx().context::<RowRevision>().is_some();
    let owner = cx.cx().owner().id();

    let name = match authored {
        Some(id) if !in_row => id,
        Some(id) => format!("{id}@{owner:?}"),
        None => {
            let occurrence = cx.occurrence(location);

            format!("{}@{owner:?}#{occurrence}", location.display())
        }
    };

    ElementId::Name(name.into())
}

fn purge_owner(ambient: &GpuiAmbient, owner: OwnerId) {
    let purged = ambient.nodes.borrow_mut().purge_owner(owner);

    drop(purged);
}

fn keyed_state<T, K>() -> KeyedState<T, K> {
    KeyedState {
        entries: HashMap::new(),
        order: Vec::new(),
        evaluated: false,
        revision: 0,
    }
}

struct KeyedState<T, K> {
    entries: HashMap<K, KeyedRow<T>>,
    order: Vec<K>,
    evaluated: bool,
    /// The enclosing row's revision `order` was evaluated at.
    revision: u64,
}

struct KeyedRow<T> {
    owner: Owner,
    cx: Cx,
    item: T,
    /// How often `item` changed.
    changes: u64,
    revision: Signal<u64>,
}

struct KeyedShared<T, K> {
    entity: RefCell<Option<Entity<KeyedRowsNode<T, K>>>>,
    items: Rc<RefCell<ItemsCompute<T>>>,
    key: Rc<RefCell<KeyCompute<T, K>>>,
    row: Rc<RefCell<RowCompute<T>>>,
    state: RefCell<KeyedState<T, K>>,
    /// How the element around the loop lays its children out, when the list's
    /// box has to do the same.
    layout: RefCell<Option<ListLayout>>,
    ambient: WeakAmbient,
}

struct KeyedRowsNode<T, K> {
    ncx: Cx,
    /// Weak, because the shared state holds this node's entity.
    keyed: Weak<KeyedShared<T, K>>,
}

impl<T, K> Render for KeyedRowsNode<T, K>
where
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.keyed_rows_rendered += 1);

        // Gone once the list's owner is disposed or its tree is released.
        let Some((keyed, ambient)) = self
            .keyed
            .upgrade()
            .and_then(|keyed| Some((Rc::clone(&keyed), keyed.ambient.upgrade()?)))
        else {
            return gpui::Empty.into_any_element();
        };

        // Set by the enclosing row, which draws before this list does.
        let revision = row_revision(&self.ncx);

        let stale = {
            let state = keyed.state.borrow();

            !state.evaluated || state.revision != revision
        };

        if stale {
            let mut ncx = self.ncx.clone();

            keyed_evaluate(&keyed, &mut ncx);
        }

        let state = keyed.state.borrow();
        let layout = keyed.layout.borrow();
        let mut element = div().flex().flex_col();

        if let Some(layout) = &*layout {
            // No rows take no room, so the parent spends no gap on the list.
            if state.order.is_empty() {
                return gpui::Empty.into_any_element();
            }

            if layout.direction == Direction::Row {
                element = element.flex_row();
            }

            element = apply_style(element, &layout.style, &rake_theme::resolve(&self.ncx));
        }

        for key in &state.order {
            let Some(entry) = state.entries.get(key) else {
                continue;
            };

            // Both terms only grow, so their sum does when either does.
            entry
                .revision
                .set_if_changed(&entry.cx, revision + entry.changes);

            let (row_cx, item) = (entry.cx.clone(), entry.item.clone());

            let mut setup = Setup::<GpuiDirectBackend>::new(row_cx, ambient.clone());

            let view = {
                let mut row = keyed.row.borrow_mut();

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
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let existing = self.keyed.entity.borrow().clone();

        if let Some(entity) = existing {
            return entity.into_any_element();
        }

        #[cfg(test)]
        bump(|stats| stats.keyed_created += 1);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectNodes, reused on every later render.
        let entity = cx.new(|_cx| KeyedRowsNode {
            ncx: self.ncx,
            keyed: Rc::downgrade(&self.keyed),
        });

        *self.keyed.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

/// The element of a retained list.
///
/// Every `*_materialized` function of a node with an entity returns its `Lazy*`
/// wrapper on every draw, not only the one that creates the entity: the wrapper
/// is part of the GPUI element id path below it.
fn keyed_materialized<T, K>(keyed: &Rc<KeyedShared<T, K>>, ncx: Cx) -> AnyElement
where
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    ViewElement::new(LazyKeyedRows {
        keyed: Rc::clone(keyed),
        ncx,
    })
    .into_any_element()
}

fn keyed_evaluate<T, K>(keyed: &KeyedShared<T, K>, ncx: &mut Cx)
where
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    // Read before `items`, so the effect subscribes to the enclosing row.
    let revision = row_revision(ncx);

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
            Some(row) => {
                if row.item != value {
                    row.item = value;
                    row.changes += 1;
                }
            }
            None => {
                let mut row_cx = ncx.child();
                let row_signal = row_cx.signal(revision);

                row_cx.provide(RowRevision(row_signal));

                state.entries.insert(
                    item_key,
                    KeyedRow {
                        owner: row_cx.owner(),
                        cx: row_cx,
                        item: value,
                        changes: 0,
                        revision: row_signal,
                    },
                );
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
        let row = keyed
            .state
            .borrow_mut()
            .entries
            .remove(&item_key)
            .expect("removed key must exist");

        #[cfg(test)]
        bump(|stats| stats.keyed_rows_disposed += 1);

        row.owner.dispose(&row.cx);

        if let Some(ambient) = keyed.ambient.upgrade() {
            purge_owner(&ambient, row.owner.id());
        }
    }

    {
        let mut state = keyed.state.borrow_mut();

        state.order = order;
        state.evaluated = true;
        state.revision = revision;
    }

    if let Some(entity) = keyed.entity.borrow().clone()
        && let Some(ambient) = keyed.ambient.upgrade()
    {
        schedule_notify(&ambient, entity);
    }
}

fn register_keyed_effect<T, K>(keyed: &Rc<KeyedShared<T, K>>, ncx: &Cx)
where
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    let keyed = Rc::downgrade(keyed);
    let mut effect_cx = ncx.clone();

    effect_cx.effect(move |ncx| {
        if let Some(keyed) = keyed.upgrade() {
            keyed_evaluate(&keyed, ncx);
        }
    });
}

struct ConditionalShared<K> {
    entity: RefCell<Option<Entity<ConditionalNode<K>>>>,
    select: Rc<RefCell<SelectCompute<K>>>,
    branch: Rc<RefCell<BranchCompute<K>>>,
    current: RefCell<Option<(K, Owner, Cx)>>,
    evaluated: Cell<bool>,
    /// The enclosing row's revision `current` was selected at.
    revision: Cell<u64>,
    ambient: WeakAmbient,
}

struct ConditionalNode<K> {
    ncx: Cx,
    /// Weak, because the shared state holds this node's entity.
    conditional: Weak<ConditionalShared<K>>,
}

impl<K> Render for ConditionalNode<K>
where
    K: PartialEq + Clone + 'static,
{
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        bump(|stats| stats.conditional_renders += 1);

        // Gone once the branch's owner is disposed or its tree is released.
        let Some((conditional, ambient)) = self
            .conditional
            .upgrade()
            .and_then(|shared| Some((Rc::clone(&shared), shared.ambient.upgrade()?)))
        else {
            return gpui::Empty.into_any_element();
        };

        // Set by the enclosing row, which draws before this branch does.
        if !conditional.evaluated.get() || conditional.revision.get() != row_revision(&self.ncx) {
            let mut ncx = self.ncx.clone();

            conditional_evaluate(&conditional, &mut ncx);
        }

        let (selected, _, branch_cx) = conditional
            .current
            .borrow()
            .clone()
            .expect("evaluated conditional must have a branch");

        let mut setup = Setup::<GpuiDirectBackend>::new(branch_cx, ambient);
        let mut branch = conditional.branch.borrow_mut();

        (**branch)(selected, &mut setup)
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
        let existing = self.conditional.entity.borrow().clone();

        if let Some(entity) = existing {
            return entity.into_any_element();
        }

        #[cfg(test)]
        bump(|stats| stats.conditional_created += 1);

        // rake-lint: allow(gpui-render-new) Deferred materialization: per-slot entity created exactly once, cached in DirectNodes, reused on every later render.
        let entity = cx.new(|_cx| ConditionalNode {
            ncx: self.ncx,
            conditional: Rc::downgrade(&self.conditional),
        });

        *self.conditional.entity.borrow_mut() = Some(entity.clone());

        entity.into_any_element()
    }
}

fn conditional_materialized<K>(conditional: &Rc<ConditionalShared<K>>, ncx: Cx) -> AnyElement
where
    K: PartialEq + Clone + 'static,
{
    ViewElement::new(LazyConditional {
        conditional: Rc::clone(conditional),
        ncx,
    })
    .into_any_element()
}

/// Re-selects the branch and returns whether it changed.
fn conditional_evaluate<K>(conditional: &ConditionalShared<K>, ncx: &mut Cx) -> bool
where
    K: PartialEq + Clone + 'static,
{
    // Read before `select`, so the effect subscribes to the enclosing row.
    conditional.revision.set(row_revision(ncx));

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

            if let Some(ambient) = conditional.ambient.upgrade() {
                purge_owner(&ambient, owner.id());
            }
        }

        let next_cx = ncx.child();

        *conditional.current.borrow_mut() = Some((selected, next_cx.owner(), next_cx));
    }

    conditional.evaluated.set(true);

    !reuse
}

fn register_conditional_effect<K>(conditional: &Rc<ConditionalShared<K>>, ncx: &Cx)
where
    K: PartialEq + Clone + 'static,
{
    let conditional = Rc::downgrade(conditional);
    let mut effect_cx = ncx.clone();

    let mut first_run = true;

    effect_cx.effect(move |ncx| {
        let Some(conditional) = conditional.upgrade() else {
            return;
        };

        let changed = conditional_evaluate(&conditional, ncx);

        // As for bound text, the first run only subscribes unless the branch
        // selected while drawing is already out of date.
        if std::mem::take(&mut first_run) && !changed {
            return;
        }

        if let Some(entity) = conditional.entity.borrow().clone()
            && let Some(ambient) = conditional.ambient.upgrade()
        {
            schedule_notify(&ambient, entity);
        }
    });
}

/// An element id unique to the owner building it, for state GPUI keeps by id
/// (hover and focus), which rows sharing a label or a location must not share.
pub(crate) fn scoped_id(cx: &Cx, id: &str) -> String {
    format!("{id}@{:?}", cx.owner().id())
}

/// The flex container of one markup element, before ids and events.
pub(crate) fn base_container(cx: &mut Setup<GpuiDirectBackend>, spec: &ContainerSpec) -> Div {
    let mut element = div().flex();

    match spec.base_direction() {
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

    apply_style(element, &spec.style, &theme)
}

/// GPUI backend for direct backend-generic lowering: `View` is a ready GPUI
/// element.
///
/// Every constructor builds real GPUI elements immediately; there is no shadow
/// tree and no per-draw interpretation pass. Reactive
/// nodes retain GPUI entities through [`DirectNodes`] keyed by
/// `(OwnerId, SourceLocation, occurrence)`.
#[derive(Clone, Copy, Default)]
pub struct GpuiDirectBackend;

impl Backend for GpuiDirectBackend {
    type View = AnyElement;
    type NativeView = AnyElement;
    type Ambient = GpuiAmbient;
    type Ext = GpuiNodeExt;

    const NAME: &'static str = "gpui";

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View {
        native()
    }

    fn capabilities() -> Capabilities {
        Capabilities::of(&[Capability::Inspection, Capability::TextInput])
    }

    fn root(
        cx: &mut Setup<Self>,
        build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        let ambient = cx.ambient().clone();
        let ncx = cx.cx().clone();
        let owner = ncx.owner().id();
        let boxed: DirectBuildFn = Box::new(build);

        let build = match ambient.nodes.borrow_mut().roots.entry(owner) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let build = Rc::clone(entry.get());

                *build.borrow_mut() = boxed;

                build
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                Rc::clone(entry.insert(Rc::new(RefCell::new(boxed))))
            }
        };

        root_materialized(build, ncx, ambient)
    }

    fn owners_disposed(ambient: &Self::Ambient, owners: &[Owner]) {
        for owner in owners {
            purge_owner(ambient, owner.id());
        }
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

        let described = Described::new(
            spec.kind,
            spec.id.as_deref(),
            spec.class.as_deref(),
            &spec.style,
            events.names(),
            &spec.location,
        );

        let mut element = base_container(cx, &spec);

        for child in children {
            element = element.child(child);
        }

        let role = spec.role().map(accesskit_role).or_else(|| {
            (spec.kind == Some(ElementKind::Paragraph)).then_some(accesskit::Role::Paragraph)
        });

        // A plain element needs no id.
        if events.is_empty()
            && role.is_none()
            && spec.aria_label.is_none()
            && spec.semantics.is_empty()
            && spec.style.variants.is_empty()
            && !scrolls(&spec)
        {
            return described.styled(&mut element).report(element);
        }

        let focusable = spec.is_focusable(&events);
        let values = semantic_values(cx, &spec.semantics, &spec.location);
        let disabled = values.disabled == Some(true);
        let id = element_id(cx, spec.id, &spec.location);
        let theme = rake_theme::resolve(cx.cx());
        let ambient = cx.ambient().clone();
        let mut element = element.id(id);

        if focusable {
            element = element.focusable().tab_stop(!disabled);
        }

        element = apply_variants(element, &spec.style, &theme, disabled);

        let level = match spec.kind {
            Some(ElementKind::Heading(level)) => Some(level),
            _ => None,
        };

        let label = values.name.clone().or(spec.aria_label);

        element = apply_semantics(element, role, level, label, &values);
        ambient.log_accessibility(&element, disabled);

        let mut element = add_events(element, events, spec.semantics.disabled, cx.cx(), &ambient);

        described.styled(&mut element).report(element)
    }

    fn text(cx: &mut Setup<Self>, text: &str) -> Self::View {
        // Written nowhere in markup, so these are told apart by their order.
        let location = SourceLocation::new("rake::text", 0, 0);

        MarkupText::written(cx, SharedString::from(text.to_owned()), &location).into_any_element()
    }

    fn located_text(cx: &mut Setup<Self>, location: SourceLocation, text: &str) -> Self::View {
        markup_text(cx, SharedString::from(text.to_owned()), &location)
    }

    fn bound_text(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        let ncx = cx.cx().clone();
        let ambient = cx.ambient().clone();
        let compute: Box<dyn FnMut(&mut Cx) -> String> = Box::new(compute);

        let (key, existing) =
            ambient
                .nodes
                .borrow_mut()
                .next::<BoundTextSlot>(ncx.owner().id(), &location, &ncx);

        if let Some(slot) = existing {
            *slot.compute.borrow_mut() = compute;

            return bound_text_materialized(&slot, ncx, &ambient);
        }

        #[cfg(test)]
        bump(|stats| stats.bound_text_created += 1);

        let slot = Rc::new(BoundTextSlot {
            view: Cell::new(None),
            compute: RefCell::new(compute),
            drawn: RefCell::new(None),
            location: cfg!(feature = "devtools").then(|| location.clone()),
            #[cfg(test)]
            effect_runs: Rc::new(Cell::new(0)),
        });

        ambient.nodes.borrow_mut().insert(key, slot.clone());

        register_bound_text_effect(&slot, &ncx, &ambient);

        bound_text_materialized(&slot, ncx, &ambient)
    }

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        build_button(cx, spec, events, |cx, spec| {
            let content = match spec.computed_label.take() {
                Some(label) => Self::bound_text(cx, spec.location.clone(), move |cx| label.get(cx)),
                None => {
                    let label = MarkupText::new(
                        SharedString::from(std::mem::take(&mut spec.label)),
                        TextKey::Label,
                        cx.ambient().text_log(),
                    );

                    boundary(label, None, &spec.location)
                }
            };

            div().child(content)
        })
    }

    fn button_with_children(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        direction: Direction,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        build_button(cx, spec, events, |_, _| {
            let element = match direction {
                Direction::Row => div().flex().flex_row(),
                Direction::Column => div().flex().flex_col(),
                _ => div().flex(),
            };

            element.children(children)
        })
    }

    fn text_input(
        cx: &mut Setup<Self>,
        spec: TextInputSpec,
        value: Signal<String>,
        disabled: impl FnMut(&mut Cx) -> bool + 'static,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        input::text_input(cx, spec, value, Box::new(disabled), events)
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: KeyedItem,
        K: Eq + Hash + Clone + 'static,
    {
        keyed_node(cx, location, None, items, key, row)
    }

    fn keyed_in<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        layout: ListLayout,
        items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: KeyedItem,
        K: Eq + Hash + Clone + 'static,
    {
        keyed_node(cx, location, Some(layout), items, key, row)
    }

    fn conditional<K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        select: impl FnMut(&mut Cx) -> K + 'static,
        branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        K: PartialEq + Clone + 'static,
    {
        let ncx = cx.cx().clone();
        let ambient = cx.ambient().clone();
        let select: SelectCompute<K> = Box::new(select);
        let branch: BranchCompute<K> = Box::new(branch);

        let (slot_key, existing) = ambient.nodes.borrow_mut().next::<ConditionalShared<K>>(
            ncx.owner().id(),
            &location,
            &ncx,
        );

        if let Some(existing) = existing {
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
            revision: Cell::new(0),
            ambient: ambient.downgrade(),
        });

        ambient
            .nodes
            .borrow_mut()
            .insert(slot_key, conditional.clone());

        register_conditional_effect(&conditional, &ncx);

        conditional_materialized(&conditional, ncx)
    }
}

/// One button around the element `content` returns, which carries the
/// button's box.
fn build_button(
    cx: &mut Setup<GpuiDirectBackend>,
    mut spec: ButtonSpec,
    events: EventHandlers,
    content: impl FnOnce(&mut Setup<GpuiDirectBackend>, &mut ButtonSpec) -> Div,
) -> AnyElement {
    let role = accesskit_role(spec.role());
    let values = semantic_values(cx, &spec.semantics, &spec.location);
    let disabled = values.disabled == Some(true);

    let described = Described::new(
        Some(ElementKind::Button),
        spec.id.as_deref(),
        spec.class.as_deref(),
        &spec.style,
        events.names(),
        &spec.location,
    );

    let id = element_id(cx, spec.id.take(), &spec.location);

    let name = values
        .name
        .clone()
        .or_else(|| spec.aria_label.take())
        .or_else(|| Some(spec.label.clone()).filter(|label| !label.is_empty()));

    let ncx = cx.cx().clone();
    let ambient = cx.ambient().clone();
    let focus_key = format!("{}/{id}", scoped_id(&ncx, &spec.location.display()));
    let theme = rake_theme::resolve(cx.cx());

    let mut element = content(cx, &mut spec);

    if !disabled {
        element = element.cursor_pointer();
    }

    let element = apply_style(element, &spec.style, &theme)
        .id(id)
        // Focusable, so the keyboard can reach and activate it.
        .focusable()
        .tab_stop(!disabled);

    let element = apply_variants(element, &spec.style, &theme, disabled);
    let element = apply_semantics(element, Some(role), None, name, &values);

    ambient.log_accessibility(&element, disabled);

    let dispatch = Dispatch::new(Rc::new(RefCell::new(events)), &ncx, &ambient)
        .refusing(spec.semantics.disabled);

    let mut element = listen(element, &dispatch);
    let described = described.styled(&mut element);

    observe_focus(element, focus_key, &dispatch, described)
}

fn keyed_node<T, K>(
    cx: &mut Setup<GpuiDirectBackend>,
    location: SourceLocation,
    layout: Option<ListLayout>,
    items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
    key: impl Fn(&T) -> K + 'static,
    row: impl FnMut(T, &mut Setup<GpuiDirectBackend>) -> AnyElement + 'static,
) -> AnyElement
where
    T: KeyedItem,
    K: Eq + Hash + Clone + 'static,
{
    let ncx = cx.cx().clone();
    let ambient = cx.ambient().clone();
    let items: ItemsCompute<T> = Box::new(items);
    let key: KeyCompute<T, K> = Box::new(key);
    let row: RowCompute<T> = Box::new(row);

    let (slot_key, existing) =
        ambient
            .nodes
            .borrow_mut()
            .next::<KeyedShared<T, K>>(ncx.owner().id(), &location, &ncx);

    if let Some(existing) = existing {
        *existing.items.borrow_mut() = items;
        *existing.key.borrow_mut() = key;
        *existing.row.borrow_mut() = row;
        *existing.layout.borrow_mut() = layout;

        return keyed_materialized(&existing, ncx);
    }

    let keyed = Rc::new(KeyedShared {
        entity: RefCell::new(None),
        items: Rc::new(RefCell::new(items)),
        key: Rc::new(RefCell::new(key)),
        row: Rc::new(RefCell::new(row)),
        state: RefCell::new(keyed_state()),
        layout: RefCell::new(layout),
        ambient: ambient.downgrade(),
    });

    ambient.nodes.borrow_mut().insert(slot_key, keyed.clone());

    register_keyed_effect(&keyed, &ncx);

    keyed_materialized(&keyed, ncx)
}

fn root_materialized(build: DirectBuild, ncx: Cx, ambient: GpuiAmbient) -> AnyElement {
    ComponentRoot {
        build,
        ncx,
        ambient,
    }
    .into_any_element()
}

/// The element [`Backend::root`] returns: markup built when it is laid out,
/// where `&mut Window` is available.
///
/// A component instance needs no entity of its own, for the same reason bound
/// text needs none. Its owner scopes the element ids below it instead, which
/// keeps the state GPUI retains by id apart between instances.
struct ComponentRoot {
    build: DirectBuild,
    ncx: Cx,
    ambient: GpuiAmbient,
}

impl ComponentRoot {
    fn element_scope(&self) -> ElementId {
        let mut hasher = DefaultHasher::new();

        self.ncx.owner().id().hash(&mut hasher);

        ElementId::NamedInteger(SharedString::new_static("rake-component"), hasher.finish())
    }
}

impl IntoElement for ComponentRoot {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ComponentRoot {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        enable_tab_navigation(window, cx);
        self.ambient.sweep(&self.ncx);

        window.with_id(self.element_scope(), |window| {
            let mut element = {
                let mut setup =
                    Setup::<GpuiDirectBackend>::new(self.ncx.clone(), self.ambient.clone());

                let mut build = self.build.borrow_mut();

                build(&mut setup)
            };

            (element.request_layout(window, cx), element)
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_id(self.element_scope(), |window| element.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_id(self.element_scope(), |window| element.paint(window, cx));
    }
}

/// GPUI root entity for a direct-lowered view.
///
/// [`Render::render`] re-runs the construction closure on every invalidation.
/// The `(OwnerId, SourceLocation, occurrence)` registry inside
/// [`DirectNodes`] makes repeated construction idempotent: reactive nodes
/// reuse their slots, keyed and conditional nodes keep their entities and
/// owners, and per-pass occurrence counters reset through the owner's
/// construction serial.
pub struct DirectRoot {
    ncx: Cx,
    ambient: GpuiAmbient,
    build: DirectBuild,
    #[cfg(test)]
    render_count: usize,
}

impl DirectRoot {
    /// Creates a root that rebuilds `build` on each draw.
    ///
    /// The root keeps `ncx`'s runtime and `ambient` alive until it is released.
    pub fn new(
        ncx: Cx,
        ambient: GpuiAmbient,
        build: impl FnMut(&mut Setup<GpuiDirectBackend>) -> AnyElement + 'static,
    ) -> Self {
        Self {
            ncx,
            ambient,
            build: Rc::new(RefCell::new(Box::new(build))),
            #[cfg(test)]
            render_count: 0,
        }
    }

    #[cfg(test)]
    fn render_count(&self) -> usize {
        self.render_count
    }
}

impl Drop for DirectRoot {
    fn drop(&mut self) {
        // Roots of one ambient share its registry; releasing one must not wipe
        // another's state. The runtime root owner still clears everything.
        let root = self.ncx.runtime().root_owner();

        let Ok(mut nodes) = self.ambient.nodes.try_borrow_mut() else {
            return;
        };

        let purged = if self.ncx.owner() == root {
            nodes.clear()
        } else {
            // A root released because its owner was disposed has usually been
            // swept already, which leaves nothing to scan for here.
            let owner = self.ncx.owner();

            if !owner.is_alive(&self.ncx)
                && (nodes.owners.contains_key(&owner.id()) || nodes.roots.contains_key(&owner.id()))
            {
                nodes.stale = true;
            }

            nodes.sweep(&self.ncx)
        };

        drop(nodes);
        drop(purged);
    }
}

impl Render for DirectRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        enable_tab_navigation(window, cx);

        #[cfg(test)]
        {
            self.render_count += 1;
        }

        self.ambient.sweep(&self.ncx);

        let mut setup = Setup::<GpuiDirectBackend>::new(self.ncx.clone(), self.ambient.clone());

        let mut build = self.build.borrow_mut();

        build(&mut setup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portable::GpuiHooks;
    use portable_counter::{direct_leaf_setup, twin_card};
    use rake_view_core::portable::{Style, UtilityUse};

    /// The spec of an element written at `markup.rs:7` with these classes.
    fn styled(classes: &str, id: &str) -> ContainerSpec {
        let location = SourceLocation::new("markup.rs", 7, 3);

        let uses: Vec<_> = classes
            .split_whitespace()
            .map(|name| UtilityUse::new(name.to_owned(), location.clone()))
            .collect();

        ContainerSpec {
            id: Some(id.to_owned()),
            style: Style::from_utilities(&uses),
            location,
            ..ContainerSpec::default()
        }
    }

    /// GPUI keeps a scroll offset by element id, which an element with neither
    /// events nor a role would not otherwise get.
    #[gpui::test]
    fn a_plain_container_with_overflow_scroll_scrolls(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let (_root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(ncx, ambient, |setup| {
                let content = div()
                    .flex_none()
                    .w(gpui::px(50.))
                    .h(gpui::px(200.))
                    .debug_selector(|| "content".to_owned())
                    .into_any_element();

                GpuiDirectBackend::container(
                    setup,
                    styled("h-[40px] overflow-y-scroll", "scroller"),
                    vec![content],
                    EventHandlers::default(),
                    Default::default(),
                )
            })
        });

        cx.run_until_parked();

        let before = cx.debug_bounds("content").expect("painted").origin.y;

        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(10.), gpui::px(10.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-30.))),
            ..Default::default()
        });
        cx.run_until_parked();

        let after = cx.debug_bounds("content").expect("painted").origin.y;

        assert_eq!(before - after, gpui::px(30.));
    }

    #[cfg(feature = "devtools")]
    struct InspectedRoot {
        store: crate::inspection::Store,
        root: Entity<DirectRoot>,
    }

    #[cfg(feature = "devtools")]
    impl Render for InspectedRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            inspection::inspect(div().size_full().child(self.root.clone())).root(
                self.store.clone(),
                0,
                crate::router::WindowId(1),
            )
        }
    }

    #[cfg(feature = "devtools")]
    #[gpui::test]
    fn markup_is_inspected_under_its_id_at_its_authored_location(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let store = crate::inspection::Store::default();

        store.attach();

        let attached = store.clone();

        let (_view, cx) = cx.add_window_view(move |_window, cx| InspectedRoot {
            store: attached,
            root: cx.new(|_| {
                DirectRoot::new(ncx, ambient, |setup| {
                    let text = GpuiDirectBackend::bound_text(
                        setup,
                        SourceLocation::new("markup.rs", 9, 5),
                        |_| "Clicks: 0".to_owned(),
                    );

                    let fixed = GpuiDirectBackend::located_text(
                        setup,
                        SourceLocation::new("markup.rs", 11, 9),
                        "Fixed words",
                    );

                    let save = GpuiDirectBackend::button(
                        setup,
                        ButtonSpec {
                            id: Some("save".into()),
                            aria_label: None,
                            label: "Save".into(),
                            computed_label: None,
                            class: Some("h-8".into()),
                            style: styled("h-8", "save").style,
                            semantics: Semantics::default(),
                            location: SourceLocation::new("markup.rs", 13, 9),
                        },
                        EventHandlers::click(|_, _| {}),
                        Default::default(),
                    );

                    let watched = GpuiDirectBackend::button(
                        setup,
                        ButtonSpec {
                            id: Some("watched".into()),
                            label: "Watched".into(),
                            location: SourceLocation::new("markup.rs", 19, 9),
                            ..ButtonSpec::default()
                        },
                        EventHandlers {
                            on_click: Some(Box::new(|_, _| {})),
                            on_focus: Some(Box::new(|_, _| {})),
                            ..EventHandlers::default()
                        },
                        Default::default(),
                    );

                    let caption = GpuiDirectBackend::located_text(
                        setup,
                        SourceLocation::new("markup.rs", 23, 13),
                        "Card words",
                    );

                    let open = GpuiDirectBackend::button_with_children(
                        setup,
                        ButtonSpec {
                            id: Some("open".into()),
                            aria_label: Some("Open card".into()),
                            location: SourceLocation::new("markup.rs", 21, 9),
                            ..ButtonSpec::default()
                        },
                        Direction::Column,
                        vec![caption],
                        EventHandlers::click(|_, _| {}),
                        Default::default(),
                    );

                    // What `view!(gpui …)` emits for one element and child.
                    let mut spec = styled("gap-2", "inline");

                    spec.class = Some("gap-2".into());

                    let described =
                        crate::portable::gpui::describe_container(&spec, true, &["gpui:on-click"]);

                    let mut host =
                        base_container(setup, &spec).child(crate::portable::gpui::child(
                            "Inline words".to_owned(),
                            SourceLocation::new("markup.rs", 17, 13),
                            setup,
                        ));

                    let inline = described.styled(&mut host).report(host);

                    let mut card = styled("p-2", "card");

                    card.class = Some("p-2".into());

                    GpuiDirectBackend::container(
                        setup,
                        card,
                        vec![text, fixed, save, inline, watched, open],
                        EventHandlers::default(),
                        Default::default(),
                    )
                })
            }),
        });

        cx.update(|window, cx| window.draw(cx).clear(cx));

        let elements = store.snapshot().elements;

        let line = |element: &crate::inspection::Element| {
            let source = element.source.as_ref().expect("a source");

            (source.file.clone(), source.line)
        };

        let card = elements
            .iter()
            .find(|element| element.semantic_id.as_deref() == Some("card"))
            .expect("the container");

        assert_eq!(line(card), ("markup.rs".to_owned(), 7));

        let text = elements
            .iter()
            .find(|element| element.text.as_deref() == Some("Clicks: 0"))
            .expect("the bound text");

        assert_eq!(line(text), ("markup.rs".to_owned(), 9));

        for (words, written) in [
            ("Fixed words", 11),
            ("Save", 13),
            ("Inline words", 17),
            ("Watched", 19),
            ("Card words", 23),
        ] {
            let text = elements
                .iter()
                .find(|element| element.text.as_deref() == Some(words))
                .unwrap_or_else(|| panic!("the text {words}"));

            assert_eq!(line(text), ("markup.rs".to_owned(), written), "{words}");

            let a11y = text.accessibility.as_ref().expect("accessibility");

            assert_eq!(a11y.name.as_deref(), Some(words), "{words}");
            assert_eq!(a11y.name_source.as_deref(), Some("text"), "{words}");
            assert_eq!(a11y.role.as_deref(), Some("Label"), "{words}");
            assert!(!a11y.focusable, "{words}");
        }

        for (id, name) in [
            ("save", "Save"),
            ("watched", "Watched"),
            ("open", "Open card"),
        ] {
            let element = elements
                .iter()
                .find(|element| element.semantic_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("the button {id}"));

            let a11y = element.accessibility.as_ref().expect("accessibility");

            assert_eq!(a11y.role.as_deref(), Some("Button"), "{id}");
            assert_eq!(a11y.name.as_deref(), Some(name), "{id}");
            assert!(a11y.focusable, "{id}");
            assert!(element.box_model.is_some(), "{id}");
        }

        for (id, tag, classes, handlers) in [
            ("card", "div", "\"p-2\"", &[][..]),
            ("save", "button", "\"h-8\"", &["click"][..]),
            ("inline", "div", "\"gap-2\"", &["click"][..]),
        ] {
            let element = elements
                .iter()
                .find(|element| element.semantic_id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("the element {id}"));

            let view = element.view.as_ref().expect("what the markup says");

            assert_eq!(view.tag, tag, "{id}");
            assert_eq!(view.style_sources[0].expression, classes, "{id}");

            let named = element
                .handlers
                .iter()
                .map(|handler| handler.name.as_str())
                .collect::<Vec<_>>();

            assert_eq!(named, handlers, "{id}");
        }
    }

    /// The text nodes GPUI is handed for one draw, sorted by what they say.
    fn spoken(
        ambient: &GpuiAmbient,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(accesskit::Role, String)> {
        ambient.start_accessibility_log();

        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });

        let mut spoken: Vec<_> = ambient
            .take_accessibility_log()
            .iter()
            .filter(|node| node.role() == accesskit::Role::Label)
            .map(|node| (node.role(), node.value().unwrap_or_default().to_owned()))
            .collect();

        spoken.sort_by(|a, b| a.1.cmp(&b.1));

        spoken
    }

    /// Every way portable markup shows a string gives the node `view!` gives
    /// one: a label whose value is the string.
    #[gpui::test]
    fn portable_strings_are_accessibility_text(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let mut ncx = ncx;
        let count = ncx.signal(0_u32);
        let root_ambient = ambient.clone();
        let root_ncx = ncx.clone();

        let (_view, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(root_ncx, root_ambient, move |setup| {
                let at = |line| SourceLocation::new("spoken.rs", line, 1);
                let fixed = GpuiDirectBackend::located_text(setup, at(1), "Fixed");

                // One site, twice: both are read.
                let again = [
                    GpuiDirectBackend::located_text(setup, at(2), "Again"),
                    GpuiDirectBackend::located_text(setup, at(2), "Again"),
                ];

                let unplaced = GpuiDirectBackend::text(setup, "Unplaced");

                let computed = GpuiDirectBackend::bound_text(setup, at(3), move |cx| {
                    format!("Count {}", count.get(cx))
                });

                let inline = crate::portable::gpui::child("Inline", at(4), setup);
                let owned = crate::portable::gpui::child("Owned".to_owned(), at(5), setup);

                // Not a string, so it speaks for itself.
                let element = crate::portable::gpui::child(div(), at(6), setup);

                let button = GpuiDirectBackend::button(
                    setup,
                    ButtonSpec {
                        label: "Save".into(),
                        location: at(7),
                        ..ButtonSpec::default()
                    },
                    EventHandlers::click(|_, _| {}),
                    Default::default(),
                );

                let computed_button = GpuiDirectBackend::button(
                    setup,
                    ButtonSpec {
                        location: at(8),
                        ..ButtonSpec::default()
                    }
                    .with_computed_label(
                        rake_view_core::portable::Bound::computed(move |cx| {
                            format!("Add {}", count.get(cx))
                        }),
                    ),
                    EventHandlers::click(|_, _| {}),
                    Default::default(),
                );

                let mut children = vec![
                    fixed,
                    unplaced,
                    computed,
                    inline,
                    owned,
                    element,
                    button,
                    computed_button,
                ];

                children.extend(again);

                GpuiDirectBackend::container(
                    setup,
                    ContainerSpec::default(),
                    children,
                    EventHandlers::default(),
                    Default::default(),
                )
            })
        });

        let labels = |words: &[&str]| {
            words
                .iter()
                .map(|words| (accesskit::Role::Label, (*words).to_owned()))
                .collect::<Vec<_>>()
        };

        assert_eq!(
            spoken(&ambient, cx),
            labels(&[
                "Add 0", "Again", "Again", "Count 0", "Fixed", "Inline", "Owned", "Save",
                "Unplaced",
            ])
        );

        count.set(&ncx, 1);
        cx.run_until_parked();

        assert_eq!(
            spoken(&ambient, cx),
            labels(&[
                "Add 1", "Again", "Again", "Count 1", "Fixed", "Inline", "Owned", "Save",
                "Unplaced",
            ])
        );
    }

    /// The shape of `examples/notes` with `notes` notes in its list: a sidebar
    /// of buttons, a button of three texts per note and a document of
    /// paragraphs.
    #[cfg(feature = "devtools")]
    fn notebook(notes: usize, setup: &mut Setup<GpuiDirectBackend>) -> AnyElement {
        fn text(setup: &mut Setup<GpuiDirectBackend>, words: String) -> AnyElement {
            let location = SourceLocation::new("notebook.rs", 1, 1);

            GpuiDirectBackend::located_text(setup, location, &words)
        }

        fn div(
            setup: &mut Setup<GpuiDirectBackend>,
            class: &str,
            children: Vec<AnyElement>,
        ) -> AnyElement {
            let mut spec = styled(class, "");

            spec.id = None;
            spec.class = Some(class.to_owned().into());

            GpuiDirectBackend::container(
                setup,
                spec,
                children,
                EventHandlers::default(),
                Default::default(),
            )
        }

        fn button(
            setup: &mut Setup<GpuiDirectBackend>,
            name: String,
            children: Vec<AnyElement>,
        ) -> AnyElement {
            GpuiDirectBackend::button_with_children(
                setup,
                ButtonSpec {
                    id: Some(name.clone().into()),
                    aria_label: Some(name.into()),
                    class: Some("flex flex-col gap-1 p-2".into()),
                    style: styled("flex flex-col gap-1 p-2", "").style,
                    location: SourceLocation::new("notebook.rs", 2, 1),
                    ..ButtonSpec::default()
                },
                Direction::Column,
                children,
                EventHandlers::click(|_, _| {}),
                Default::default(),
            )
        }

        let mut sidebar = Vec::new();

        for name in ["All notes", "Pinned", "Archive", "New note"] {
            let words = text(setup, name.to_owned());

            sidebar.push(button(setup, name.to_owned(), vec![words]));
        }

        let mut list = Vec::new();

        for note in 0..notes {
            let mut lines = Vec::new();

            for line in [
                format!("Note {note}"),
                "A preview of what the note says".to_owned(),
                "Edited today".to_owned(),
            ] {
                let words = text(setup, line);

                lines.push(div(setup, "flex flex-col", vec![words]));
            }

            list.push(button(setup, format!("Note {note}"), lines));
        }

        let mut document = Vec::new();

        for name in ["Save", "Pin", "Archive note", "Copy"] {
            let words = text(setup, name.to_owned());

            document.push(button(setup, name.to_owned(), vec![words]));
        }

        for line in 0..8 {
            let words = text(setup, format!("Paragraph {line} of the document"));

            document.push(div(setup, "flex flex-col p-2", vec![words]));
        }

        let sidebar = div(setup, "flex flex-col gap-2 p-4", sidebar);
        let list = div(setup, "flex flex-col gap-1", list);
        let document = div(setup, "flex flex-col gap-4 p-4", document);

        div(
            setup,
            "flex flex-row size-full",
            vec![sidebar, list, document],
        )
    }

    /// The one reply `rake ctl inspect tree` reads, for a notebook of `notes`.
    #[cfg(feature = "devtools")]
    fn notebook_reply(notes: usize, cx: &mut gpui::TestAppContext) -> crate::inspection::Snapshot {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let store = crate::inspection::Store::default();

        store.attach();

        let attached = store.clone();

        let (_view, cx) = cx.add_window_view(move |_window, cx| InspectedRoot {
            store: attached,
            root: cx.new(|_| DirectRoot::new(ncx, ambient, move |setup| notebook(notes, setup))),
        });

        cx.update(|window, cx| window.draw(cx).clear(cx));

        store.snapshot()
    }

    #[cfg(feature = "devtools")]
    #[gpui::test]
    fn a_notebook_of_two_dozen_notes_is_captured_whole(cx: &mut gpui::TestAppContext) {
        let reply = notebook_reply(24, cx);

        // `examples/notes` shows about 170 boundaries with six rows in view.
        assert!(reply.elements.len() > 200, "{}", reply.elements.len());
        assert_eq!(reply.omitted, 0, "{}", reply.coverage);

        for note in 0..24 {
            let words = format!("Note {note}");

            assert!(
                reply
                    .elements
                    .iter()
                    .any(|element| element.text.as_deref() == Some(&words)),
                "{words}"
            );
        }

        assert!(serde_json::to_vec(&reply).unwrap().len() < crate::inspection::MAX_SNAPSHOT_BYTES);
    }

    #[cfg(feature = "devtools")]
    #[gpui::test]
    fn a_tree_too_big_for_one_reply_says_what_it_left_out(cx: &mut gpui::TestAppContext) {
        let reply = notebook_reply(120, cx);
        let styled = |element: &crate::inspection::Element| element.resolved.is_some();

        assert!(reply.omitted > 0);
        assert!(
            reply.coverage.starts_with("INCOMPLETE: "),
            "{}",
            reply.coverage
        );
        assert!(reply.coverage.contains("Resolved styles are left out"));
        // Styles go before boundaries do.
        assert!(!reply.elements.iter().any(styled));
        assert!(serde_json::to_vec(&reply).unwrap().len() < crate::inspection::MAX_SNAPSHOT_BYTES);
    }

    /// Keeps GPUI element state under an id every instance shares, and records
    /// which state it was given.
    #[derive(gpui::IntoElement)]
    struct StateProbe {
        seen: Rc<RefCell<Vec<EntityId>>>,
    }

    impl RenderOnce for StateProbe {
        fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
            let state = window.use_keyed_state("probe", cx, |_, _| ());

            self.seen.borrow_mut().push(state.entity_id());

            gpui::Empty
        }
    }

    #[gpui::test]
    fn component_roots_keep_their_own_element_state(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let seen = Rc::new(RefCell::new(Vec::new()));
        let probed = Rc::clone(&seen);

        let (root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(ncx, ambient, move |setup| {
                let mut element = div();

                for name in ["first", "second"] {
                    let seen = Rc::clone(&probed);

                    element = element.child(setup.scope(name, |setup| {
                        GpuiDirectBackend::root(setup, move |_| {
                            ViewElement::new(StateProbe {
                                seen: Rc::clone(&seen),
                            })
                            .into_any_element()
                        })
                    }));
                }

                element.into_any_element()
            })
        });

        cx.run_until_parked();
        seen.borrow_mut().clear();
        cx.update(|_window, app| root.update(app, |_, cx| cx.notify()));
        cx.run_until_parked();

        let first_draw = std::mem::take(&mut *seen.borrow_mut());

        cx.update(|_window, app| root.update(app, |_, cx| cx.notify()));
        cx.run_until_parked();

        assert_eq!(first_draw.len(), 2);
        assert_ne!(
            first_draw[0], first_draw[1],
            "instances must not share state"
        );
        assert_eq!(*seen.borrow(), first_draw, "state must survive a redraw");
    }

    #[gpui::test]
    fn nodes_inside_an_explicit_scope_are_reused_across_passes(cx: &mut gpui::TestAppContext) {
        reset_direct_stats();

        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let label = {
            let mut ncx = ncx.clone();

            ncx.signal(1_u32)
        };

        let root_ambient = ambient.clone();

        let (root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(ncx, root_ambient, move |setup| {
                setup.scope("card", |setup| twin_card(setup, label))
            })
        });

        cx.run_until_parked();

        for _ in 0..3 {
            cx.update(|_window, app| root.update(app, |_, cx| cx.notify()));
            cx.run_until_parked();
        }

        assert_eq!(direct_stats().bound_text_created, 1);
        assert_eq!(ambient.node_count(), 1);
    }

    #[gpui::test]
    fn direct_leaf_builds_and_updates(cx: &mut gpui::TestAppContext) {
        reset_direct_stats();

        let (ncx, leaf, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();
            let runtime = hooks.runtime();
            let ncx = runtime.root_cx();
            let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
            let leaf = direct_leaf_setup(&mut setup);

            (ncx, leaf, ambient)
        });

        let leaf_for_view = leaf.clone();
        let root_ncx = ncx.clone();
        let root_ambient = ambient.clone();

        let (root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(root_ncx, root_ambient, move |setup| {
                leaf_for_view.view(setup)
            })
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

        // Remove three keyed rows: exactly three owners dispose and their
        // registry entries are purged.
        let nodes_before = ambient.node_count();
        let before = direct_stats();

        leaf.rows.set(&ncx, vec![4]);
        cx.run_until_parked();

        assert_eq!(
            direct_stats().keyed_rows_disposed - before.keyed_rows_disposed,
            3,
            "removing three keyed rows should dispose three owners"
        );
        assert!(
            ambient.node_count() < nodes_before,
            "removed row owners must purge their registry entries"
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

    #[gpui::test]
    fn repeated_view_site_keeps_separate_state(cx: &mut gpui::TestAppContext) {
        reset_direct_stats();

        let (ncx, ambient, first, second) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();
            let runtime = hooks.runtime();
            let ncx = runtime.root_cx();
            let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
            let first = setup.signal(1_u32);
            let second = setup.signal(2_u32);

            (ncx, ambient, first, second)
        });

        let build = move |setup: &mut Setup<GpuiDirectBackend>| {
            div()
                .child(twin_card(setup, first))
                .child(twin_card(setup, second))
                .into_any_element()
        };

        let root_ncx = ncx.clone();
        let root_ambient = ambient.clone();

        let (_root, cx) =
            cx.add_window_view(move |_window, _cx| DirectRoot::new(root_ncx, root_ambient, build));

        cx.run_until_parked();

        assert_eq!(
            direct_stats().bound_text_created,
            2,
            "two invocations of one view! site must create two entities"
        );

        // GPUI dirties ancestors on child notify and refreshes the whole
        // subtree, so render counts cannot distinguish the two texts. Effect
        // runs can: each card's effect must track only its own signal.
        let effect_runs: Vec<Rc<Cell<u32>>> = {
            let nodes = ambient.nodes.borrow();

            nodes
                .slots()
                .filter_map(|slot| slot.downcast_ref::<BoundTextSlot>())
                .map(|slot| slot.effect_runs.clone())
                .collect()
        };

        assert_eq!(effect_runs.len(), 2, "expected two bound text slots");

        let total_runs = || effect_runs.iter().map(|runs| runs.get()).sum::<u32>();

        let before = total_runs();

        first.set(&ncx, 10);
        cx.run_until_parked();

        assert_eq!(
            total_runs() - before,
            1,
            "writing the first card's signal must run exactly one effect"
        );
        assert_eq!(
            direct_stats().bound_text_created,
            2,
            "signal writes must not recreate entities"
        );

        let before = total_runs();

        second.set(&ncx, 20);
        cx.run_until_parked();

        assert_eq!(
            total_runs() - before,
            1,
            "writing the second card's signal must run exactly one effect"
        );
    }

    #[gpui::test]
    fn scope_keys_retain_owners_across_reorder(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();
            let runtime = hooks.runtime();
            let ncx = runtime.root_cx();

            let (a1, b1) = {
                let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
                let a = setup.scope("a", |setup| setup.cx().owner());
                let b = setup.scope("b", |setup| setup.cx().owner());

                (a, b)
            };

            // Second pass with reversed scope order keeps per-key owners.
            let (b2, a2) = {
                let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
                let b = setup.scope("b", |setup| setup.cx().owner());
                let a = setup.scope("a", |setup| setup.cx().owner());

                (b, a)
            };

            assert_eq!(a1.id(), a2.id(), "scope key a must retain its owner");
            assert_eq!(b1.id(), b2.id(), "scope key b must retain its owner");
            assert_ne!(a1.id(), b1.id(), "distinct keys must own distinct owners");

            // Third pass without "b": its owner is disposed at pass end.
            {
                let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
                let _ = setup.scope("a", |setup| setup.cx().owner());
            }

            assert!(
                !b1.is_alive(&ncx),
                "unseen scope key must dispose its owner"
            );
            assert!(a1.is_alive(&ncx), "seen scope key must stay alive");
        });
    }

    #[gpui::test]
    fn removed_rows_release_nested_component_entries(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient, rows) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();
            let runtime = hooks.runtime();
            let ncx = runtime.root_cx();
            let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
            let rows = setup.signal(vec![1_u32, 2, 3]);

            (ncx, ambient, rows)
        });

        // Each row holds a component-shaped child: its own scoped owner, a
        // root entity, and a reactive node below that root.
        let build = move |setup: &mut Setup<GpuiDirectBackend>| {
            GpuiDirectBackend::keyed(
                setup,
                SourceLocation::new("rows", 1, 1),
                move |cx| rows.get(cx),
                |row| *row,
                |row, setup| {
                    setup.scope("child", |setup| {
                        GpuiDirectBackend::root(setup, move |setup| {
                            GpuiDirectBackend::bound_text(
                                setup,
                                SourceLocation::new("child", 1, 1),
                                move |_| row.to_string(),
                            )
                        })
                    })
                },
            )
        };

        let root_ncx = ncx.clone();
        let root_ambient = ambient.clone();

        let (_root, cx) =
            cx.add_window_view(move |_window, _cx| DirectRoot::new(root_ncx, root_ambient, build));

        cx.run_until_parked();

        let mounted = (ambient.node_count(), ambient.root_count());

        assert_eq!(mounted.1, 3, "expected one component root per row");

        for first in [10_u32, 20, 30] {
            rows.set(&ncx, vec![first, first + 1, first + 2]);
            cx.run_until_parked();

            assert_eq!(
                (ambient.node_count(), ambient.root_count()),
                mounted,
                "replaced rows must release their descendants' registry entries"
            );
        }

        rows.set(&ncx, Vec::new());
        cx.run_until_parked();

        assert_eq!(
            (ambient.node_count(), ambient.root_count()),
            (1, 0),
            "only the keyed list itself stays registered"
        );
    }

    /// A text node is one element, with or without its accessibility node; both
    /// forms must lay out as `div`-wrapped text does.
    #[gpui::test]
    fn bare_text_lays_out_like_wrapped_text(cx: &mut gpui::TestAppContext) {
        const SHORT: &str = "42";
        const LONG: &str = "a longer sentence that has to wrap onto several lines";

        type Layout = fn(Div) -> Div;

        let layouts: [(&str, Layout); 12] = [
            ("column", |d| d.flex().flex_col()),
            ("column-start", |d| d.flex().flex_col().items_start()),
            ("column-center", |d| {
                d.flex().flex_col().items_center().text_center()
            }),
            ("column-narrow", |d| d.flex().flex_col().w(gpui::px(60.))),
            ("row", |d| d.flex().flex_row()),
            ("row-center", |d| {
                d.flex().flex_row().items_center().gap(gpui::px(4.))
            }),
            ("row-narrow", |d| d.flex().flex_row().w(gpui::px(40.))),
            ("row-wrap", |d| {
                d.flex().flex_row().flex_wrap().w(gpui::px(90.))
            }),
            ("row-tall", |d| d.flex().flex_row().h(gpui::px(80.))),
            ("baseline", |d| {
                d.flex().flex_row().items_baseline().text_xl()
            }),
            ("block", |d| d.block().w(gpui::px(120.))),
            ("grid", |d| d.grid()),
        ];

        #[derive(Clone, Copy)]
        enum Form {
            Wrapped,
            Bare,
            Named,
        }

        struct Case {
            layout: Layout,
            text: &'static str,
            form: Form,
        }

        impl Render for Case {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let marker = |name: &'static str| {
                    div()
                        .size(gpui::px(8.))
                        .flex_none()
                        .debug_selector(move || name.to_owned())
                };

                let markup =
                    |log| MarkupText::new(self.text.into(), TextKey::Label, log).into_any_element();

                // A log, as a screen reader would, asks for the named form.
                let text = match self.form {
                    Form::Wrapped => div().child(self.text).into_any_element(),
                    Form::Bare => markup(None),
                    Form::Named => markup(Some(Rc::default())),
                };

                // The outer column lets the box shrink to fit its content, so
                // its bounds and the trailing marker expose the text's size.
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .w(gpui::px(300.))
                    .child(
                        (self.layout)(div())
                            .debug_selector(|| "box".to_owned())
                            .child(marker("before"))
                            .child(text)
                            .child(marker("after")),
                    )
            }
        }

        for (name, layout) in layouts {
            let mut bounds = |text, form| {
                let (_, cx) = cx.add_window_view(move |_, _| Case { layout, text, form });

                cx.run_until_parked();

                ["box", "before", "after"]
                    .map(|selector| cx.debug_bounds(selector).expect("painted element"))
            };

            for text in [SHORT, LONG] {
                let wrapped = bounds(text, Form::Wrapped);

                assert_eq!(bounds(text, Form::Bare), wrapped, "{name}: {text:?}");
                assert_eq!(bounds(text, Form::Named), wrapped, "{name}: {text:?}");
            }

            assert_ne!(
                bounds(SHORT, Form::Bare),
                bounds(LONG, Form::Bare),
                "{name}: the text's size must be observable"
            );
        }
    }

    /// Mounting a reactive node draws it once, and a write that lands between
    /// that draw and the node's first effect run still reaches the screen.
    #[gpui::test]
    fn first_effect_run_redraws_only_for_a_new_value(cx: &mut gpui::TestAppContext) {
        for written in [1_u32, 2] {
            reset_direct_stats();

            let (ncx, ambient, value) = cx.update(|app| {
                let hooks = GpuiHooks::new(app);
                let ambient = hooks.ambient();
                let runtime = hooks.runtime();
                let ncx = runtime.root_cx();
                let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());
                let value = setup.signal(1_u32);

                (ncx, ambient, value)
            });

            let mut registered = false;

            let build = move |setup: &mut Setup<GpuiDirectBackend>| {
                // Queued before the node's own effects, so it runs first in
                // the flush that follows the mounting draw.
                if !std::mem::replace(&mut registered, true) {
                    setup.cx().effect(move |cx| value.set(cx, written));
                }

                let text = GpuiDirectBackend::bound_text(
                    setup,
                    SourceLocation::new("text", 1, 1),
                    move |cx| value.get(cx).to_string(),
                );

                let branch = GpuiDirectBackend::conditional(
                    setup,
                    SourceLocation::new("branch", 1, 1),
                    move |cx| value.get(cx),
                    |selected, setup| GpuiDirectBackend::text(setup, &selected.to_string()),
                );

                div().child(text).child(branch).into_any_element()
            };

            let root_ncx = ncx.clone();
            let root_ambient = ambient.clone();

            let (_root, cx) = cx.add_window_view(move |_window, _cx| {
                DirectRoot::new(root_ncx, root_ambient, build)
            });

            cx.run_until_parked();

            let stats = direct_stats();
            let draws = written;

            assert_eq!(
                (stats.bound_text_renders, stats.conditional_renders),
                (draws, draws),
                "writing {written} over 1"
            );
        }
    }

    #[gpui::test]
    fn portable_component_tree_updates_on_signal_writes(cx: &mut gpui::TestAppContext) {
        reset_direct_stats();

        let (mut ncx, ambient, control) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();
            let runtime = hooks.runtime();
            let mut ncx = runtime.root_cx();
            let control = portable_counter::CounterControl::default();

            ncx.provide(control.clone());

            (ncx, ambient, control)
        });

        let root_ncx = ncx.clone();
        let root_ambient = ambient.clone();

        let (_root, cx) = cx.add_window_view(move |_window, _cx| {
            DirectRoot::new(root_ncx, root_ambient, move |setup| {
                portable_counter::Counter::<GpuiDirectBackend>::new(
                    portable_counter::CounterProps {},
                )
                .instantiate(setup)
            })
        });

        cx.run_until_parked();

        let stats = direct_stats();

        assert!(stats.bound_text_created > 0, "bound text never rendered");
        assert!(
            stats.keyed_rows_built >= 3,
            "expected the three initial keyed rows"
        );
        assert!(
            stats.conditional_created > 0,
            "expected Badge and capability conditionals"
        );

        // Increment flips the tracked `emphasized` prop on the nested Badge:
        // the memo update must swap its conditional branch and dispose the
        // old branch owner exactly once.
        let before = direct_stats();

        assert!(control.increment(&mut ncx).is_some());
        cx.run_until_parked();

        let after = direct_stats();

        assert!(
            after.bound_text_renders > before.bound_text_renders,
            "signal write did not re-render bound text"
        );
        assert!(
            after.conditional_disposed > before.conditional_disposed,
            "tracked prop flip should dispose the old Badge branch"
        );
        assert_eq!(
            after.keyed_rows_disposed, before.keyed_rows_disposed,
            "count writes must not dispose keyed row owners"
        );

        // Append a row: the keyed list grows, retained keys keep their owners.
        let before = direct_stats();

        assert!(control.add_row(&mut ncx).is_some());
        cx.run_until_parked();

        let after = direct_stats();

        assert!(
            after.keyed_rows_built > before.keyed_rows_built,
            "add_row did not build a new keyed row"
        );
        assert_eq!(
            after.keyed_rows_disposed, before.keyed_rows_disposed,
            "appending a row must not dispose retained owners"
        );
    }
}
