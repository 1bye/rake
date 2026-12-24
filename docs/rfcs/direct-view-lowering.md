# Direct backend-generic view lowering

Status: implemented through step 9 (Phase 3 of `renderer-agnostic-views`), with
two backend-specific emitters kept by owner decision (2026-12-23, see
[Owner decisions (2026-12-23)](#owner-decisions-2026-12-23)). Sections that
argue for a single lowering record the original proposal.
Refs: [renderer-agnostic-views RFC](renderer-agnostic-views.md), #120, PR #125.

## Problem

`view!` still has two production lowerings:

- `expand_unified` (`crates/rake-view-syntax/src/view/diagnostics.rs`) emits
  concrete GPUI builder calls. It is the only path that supports the full
  vocabulary: typed components, entity children, style closures, `key-context`,
  focus handles, `cx.listener` handlers, ARIA expressions, and paragraph
  composition.
- `expand_portable` (`crates/rake-view-syntax/src/view/portable.rs`) emits
  `<B as rake::portable::Backend>::…` constructor calls. It covers the portable
  subset (containers, text, bound text, buttons, keyed lists, conditionals,
  `<native>` embeds) and is the only lowering that is backend-generic.

On GPUI, the portable path does not actually construct GPUI views. `GpuiBackend`
(`crates/rake-gpui/src/portable.rs`) builds a retained `PortableView` enum tree —
a shadow AST — which `PortableRoot` re-interprets into GPUI elements on every
render. That violates RFC Decision 4: exactly one production lowering emitting
backend-generic construction through static backend traits, with no mandatory
shadow tree on GPUI.

## The constraint that shapes the design

GPUI elements are single-use. `AnyElement` is consumed by
`request_layout`/`prepaint`/`paint`; a `Render::render` impl must produce a
fresh element tree on every call. Entities embedded via `.child(entity)` are
`ViewElement`s whose `Render::render` re-runs whenever an ancestor draws
(uncached path), and `cx.notify()` marks the view *and all ancestors* dirty,
which schedules a draw. There is no way to "build the GPUI tree once and keep
it" — the current `PortableView` shadow tree exists precisely because something
must be retained and re-interpreted per render.

Therefore "no shadow tree" cannot mean "store `AnyElement`s". It means:

1. Construction re-runs on every render and emits direct GPUI builder calls
   (`div()`, `.on_click(...)`, `.id(...)`, `apply_style`) — identical in cost
   class to today's `expand_unified` output.
2. The only retained state is what genuinely needs identity: reactive node
   entities (bound text, keyed lists, conditionals), neutral owners, signals,
   and a per-tree node registry that makes constructors idempotent across
   re-renders.

`PortableView` is replaced by a registry of *live node entities* — real GPUI
views that own their invalidation — not by a second AST.

> Narrowed later: only keyed lists, conditionals and text fields are entities.
> Computed text and component roots are plain elements, because no view in the
> tree is cached and an entity of their own saved no work. See "Portable mount
> performance status" in `renderer-agnostic-views.md`. The `bound_text` and
> `Backend::root` paragraphs below describe the design as first built.

## One lowering

> Superseded on 2026-12-23: `expand_unified` and `expand_zgx` stay. See the
> owner decisions at the end.

`expand_portable` becomes the single lowering (internally renamed; the public
`view!` grammar is unchanged). `expand_unified` and `expand_zgx` are deleted;
`view!(zgx => …)` emits `<ZgxBackend as Backend>` calls through the same
emitter with a concrete backend parameter, exactly like `view!(gpui => …)` will
emit `<GpuiBackend as Backend>` calls. Backend selection stays static and
compile-time; there is no runtime dispatch and no retained AST on any backend.

The lowering already emits the right shape:

```rust
// view! { cx => <div class="p-4">{count.get(cx)}</div> }
<#param as #rake::portable::Backend>::container(
    &mut *#cx,
    #rake::portable::ContainerSpec { kind: Some(ElementKind::Div), class: Some("p-4".into()), .. },
    vec![<#param as #rake::portable::Backend>::bound_text(
        &mut *#cx,
        #loc,
        move |#cx| { let _ = &#cx; ToString::to_string(&(count.get(#cx))) },
    )],
    Default::default(),
    Default::default(), // ext
)
```

## Trait surface (v2)

`rake_view_core::portable::Backend` evolves as follows. Signatures shown are
the target; `…` marks unchanged existing items.

```rust
pub trait Backend: Sized + 'static {
    type View: 'static;
    type NativeView: 'static;

    /// Backend services reachable during construction: app/executor handles,
    /// the per-tree node registry, and the dirty-notification sink. `Clone`
    /// shares the registry; `()` for backends that need nothing.
    type Ambient: Clone + 'static;

    /// Per-node extension payload built from `gpui:`-namespaced attributes.
    /// `()` for backends without hooks. Always `Default`.
    type Ext: Default + 'static;

    /// Stable backend name for skip-and-warn diagnostics.
    const NAME: &'static str;

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View;
    fn capabilities() -> Capabilities { … }
    fn supports(capability: Capability) -> bool { … }

    /// Wraps a complete mountable construction into the backend's root view.
    ///
    /// GPUI defers `build` into an entity render so construction re-runs per
    /// draw with idempotent constructors; zgx runs it eagerly and returns the
    /// retained `compose::View`.
    fn root(
        cx: &mut Setup<Self>,
        build: impl FnOnce(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View;

    fn container(
        cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        ext: Self::Ext,
    ) -> Self::View;

    fn text(cx: &mut Setup<Self>, text: &str) -> Self::View;

    fn bound_text(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View;

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        on_click: impl FnMut(ClickEvent, &mut Cx) + 'static,
        ext: Self::Ext,
    ) -> Self::View;

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where T: Clone + 'static, K: Eq + Hash + Clone + 'static;

    fn conditional<K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        select: impl FnMut(&mut Cx) -> K + 'static,
        branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where K: PartialEq + Clone + 'static;
}
```

`Setup<B>` gains the ambient:

```rust
pub struct Setup<B: Backend> {
    cx: Cx,
    ambient: B::Ambient,
    views: Vec<B::View>,
}

impl<B: Backend> Setup<B> {
    pub fn new(cx: Cx, ambient: B::Ambient) -> Self;
    pub fn ambient(&self) -> &B::Ambient;
    pub fn cx(&mut self) -> &mut Cx;
    pub fn signal<T: 'static>(&mut self, value: T) -> Signal<T>;
    pub fn memo<T, F>(&mut self, compute: F) -> Memo<T>;
    pub fn child_setup(&mut self) -> Self;   // clones ambient (Rc-shared registry)
    pub fn push_child(&mut self, view: B::View);
    pub fn drain_children(&mut self) -> Vec<B::View>;
}
```

`portable::mount` becomes `mount(runtime, ambient, build)` and routes through
`B::root`.

### Why `location` parameters

Reactive constructors need stable node identity so re-renders return the same
retained node instead of duplicating it. `SourceLocation` (file:line:column of
the markup node) is already computed for `ContainerSpec`/`ButtonSpec`; the
lowering emits it for `bound_text`/`keyed`/`conditional` as well. Keyed rows
and conditional branches construct under *child* owners, so
`(owner, location)` is unique per node instance: two rows of one `for` loop
share a location but have different row owners; two branches share a location
but have different branch owners.

`Owner` gains public identity (`PartialEq + Eq + Hash`, or an `Owner::id()`
newtype over the existing private `OwnerKey`) in `rake-reactive`. This is the
only neutral-runtime change the design requires.

### Identity when one `view!` site runs more than once per owner

`(owner, location)` is not unique on its own. A helper function that contains
`view!` and is called twice under the same parent runs the same source
locations under the same owner, so both calls would share one registry slot
and the second call would reuse the first call's reactive state.

The registry key is therefore `(owner, location, occurrence)`. `occurrence` is
a per-pass counter for each `(owner, location)` pair, reset at the start of
every construction pass (`DirectRoot` render, keyed-row render, conditional
branch render). Two calls of the same helper get occurrences 0 and 1.

Occurrence numbering is stable only while the call order under an owner is
stable. When helper calls are made conditionally or in a loop in plain Rust
(outside `view!` control flow, which already creates child owners), the
caller wraps each call in an explicit scope:
`setup.scope(key, |setup| card(setup, item))`. `Setup::scope` creates or
reuses a child owner keyed by `(owner, key)` and disposes it when the key is
not seen during a pass. Debug builds warn when one `(owner, location)` pair
records more than one occurrence in a pass without a scope, because that
pattern is correct only for a fixed call order.

### Why `Ambient` instead of ambient-free constructors

`bound_text`/`keyed`/`conditional` must create backend entities and schedule
invalidations, but construction runs inside a parent `Render::render` where
`&mut App` is already borrowed — `AsyncApp::update` would panic on re-entry.
Two mechanisms cover this:

- **Deferred materialization.** A reactive constructor first registers an empty
  slot `Rc<RefCell<Option<Entity<Node>>>>` in the ambient registry, then returns
  a `RenderOnce` element whose `render(window, cx)` receives `&mut App` and
  calls `cx.new(...)` exactly once, filling the slot. On later constructions
  the registry hits and the constructor returns `entity.into_any_element()`
  directly — no wrapper, no allocation beyond the element handle.
- **Notify via spawn, not update.** Neutral effects run inside
  `runtime.flush()`, which can itself run inside an event handler holding
  `&mut App`. Effects therefore push a notify thunk onto the ambient dirty
  sink; whoever called `flush` drains it afterwards with `&mut App`
  (event handlers) or via `AsyncApp::update` inside the scheduled flush task
  (`GpuiHooks::schedule_flush`). Spawning one task per notification is the
  fallback if a shared sink proves awkward; it is re-entrancy-safe everywhere.

`Ambient` for GPUI is therefore:

```rust
#[derive(Clone)]
pub struct GpuiAmbient {
    app: AsyncApp,
    nodes: Rc<RefCell<DirectNodes>>,
    dirty: Rc<RefCell<Vec<Rc<dyn Fn(&mut App)>>>>,
}
```

`DirectNodes` is `HashMap<(OwnerId, SourceLocation, u32), Box<dyn Any>>` (the `u32` is the occurrence) holding
per-node slots; entries are purged when their owner is disposed (keyed /
conditional nodes purge row/branch owners explicitly; the root entity drops
the whole map on release).

## GPUI instantiation, concretely

`type View = AnyElement`; `type NativeView = AnyElement`; `type Ext =
GpuiNodeExt`; `Ambient = GpuiAmbient`.

- `container` → `div()` + `spec.id` + `apply_style` (the existing
  `StyleProperty`→GPUI mapping moves from `render_node` to construction time)
  + `attach_events` + `.children(children)` → `into_any_element()`. Semantic
  kinds map to flex direction/typography exactly as `render_node` does today.
- `text` → `div().child(text)` (block) — paragraph/inline flow handled by the
  parent container kind, matching `base_direction` today.
- `bound_text` → registry lookup; miss → lazy `RenderOnce` that creates
  `Entity<BoundTextNode>`; hit → `entity.into_any_element()`. The node stores
  `ncx: Cx` + `compute: Rc<RefCell<dyn FnMut(&mut Cx) -> String>>` and a neutral
  `effect` that re-runs `compute` on dependency change and schedules a notify.
  `Render` recomputes the string fresh each draw — no cached text, no stale
  closures (the slot's compute cell is refreshed on every construction).
- `button` → `div().id(..).on_click(..).child(label)` + style; the neutral
  handler is wrapped in a GPUI `on_click` that converts `ClickEvent`, runs the
  handler against a cloned `Cx`, flushes the runtime, and drains dirty
  notifications — the same protocol `attach_events` uses today minus
  `PortableRoot`.
- `keyed` → `Entity<KeyedRowsNode<T, K>>`. State: `entries:
  HashMap<K, KeyedRow<T>>` (owner, context, item, change count) and `order:
  Vec<K>`. A neutral effect re-evaluates `items`, diffs keys, disposes removed
  row owners (purging their registry entries), creates child owners for new
  keys, counts changed items, and notifies. Each row provides a revision
  signal that advances with its item; node effects inside the row read it, so
  they rerun against refreshed closures. `Render`
  rebuilds row elements per draw: for each key it resets nothing (location-keyed
  registry needs no ordinals) and calls `row(item, &mut Setup::new(row_cx))`,
  collecting `AnyElement`s into `.children(...)`. Row markup is rebuilt per
  draw exactly like concrete lowering; reactive nodes inside rows hit their
  `(row_owner, location)` registry slots.
- `conditional` → `Entity<ConditionalNode<K>>`, same pattern with a single
  retained `(K, Owner, Cx)` branch slot.
- `embed_native` → calls the closure eagerly; `NativeView = AnyElement`.

`Backend::root` for GPUI returns `Entity<DirectRoot<B>>::into_any_element()`
where `DirectRoot` stores `ncx` + the `build` closure and re-invokes
`build(&mut Setup::new(ncx, ambient))` inside `Render`. This is the piece that
makes mount-once portable components and re-rendering GPUI views the same
mechanism: the component body (signals, memos, resources) runs once in
`instantiate`; the `view!` tail re-runs per draw.

### Expected expansion

For `examples/portable-counter`'s `Counter` on GPUI, `instantiate` emits
roughly:

```rust
let count = setup.signal(0_u32);
let rows  = setup.signal(vec![1_u32, 2, 3]);
// …
GpuiBackend::root(cx, move |cx| {
    rake::view! { cx => /* expand_portable output: container/text/
                          bound_text/button/keyed/conditional calls */ }
})
```

Every `view!` node becomes a direct `div()`/entity constructor call. The only
allocations beyond today's concrete lowering are the per-reactive-node entity
handles and registry slots — O(reactive nodes), not O(tree size).

On zgx the identical `view!` output calls `ZgxBackend::{container,text,
bound_text,button,keyed,conditional}` which already construct
`zgx::compose::View` directly with copy-out effects; `root` runs `build`
eagerly. No shadow tree exists on either backend.

## Component ownership, children, and `#[rake::component]`

- **Setup-once / render-per-draw.** `#[rake::component]` on
  `fn f<B: Backend>(props…, cx: &mut Setup<B>) -> B::View` generates a struct
  `F<B>` + `F::new(props)` + `F::instantiate(self, cx) -> B::View`. `instantiate`
  runs prop/setup statements once, then returns `B::root(cx, move |cx| { /*
  view! expansion */ })`. Props are moved into the render closure; tracked props
  become `Memo` inputs so prop changes invalidate only dependent nodes.
- **Children.** Component tags lower to `Children<B>(Vec<B::View>)` — a typed
  newtype with `iter`/`into_vec`/`is_empty` — replacing `Vec<AnyElement>` and
  `ViewComponentChildren`. Nested markup under a component tag is expanded with
  `child_setup` into the children collection, then passed as the `children`
  prop. This matches the existing `expand_children_into` protocol but emits
  `B::View` instead of GPUI elements.
- **Neutral context.** `Cx`/`Setup<B>` is the only context inside portable
  components: `signal`, `memo`, `effect`, `spawn`, `on_cleanup`, `resource`,
  `context`/`provide` all come from `rake-reactive`. `rake::reactive` (the
  GPUI-native entity signals) remains for non-portable GPUI code; migrated
  views use neutral signals so expressions like `{count.get(cx)}` work on both
  backends.
- **Keys.** `for` loops keep the current contract: exactly one element child,
  stable `id` expression as key, `(parent owner path, key, row type)` identity.
  `keyed` documents already specify disposal semantics; the GPUI node entity
  implements them with real owner disposal.
- **Effects/tasks.** `cx.effect`/`cx.spawn`/`cx.on_cleanup` are unchanged —
  they are owner-scoped in `rake-reactive`. GPUI ambient supplies executor
  scheduling through `GpuiHooks` (already exists) and view notification
  through the dirty sink.
- **Component tags in portable markup.** `expand_portable` learns
  `ElementKind::Component`: emits child setup + `F::new(props).instantiate(...)`
  + children collection. This is new surface — today portable markup rejects
  component tags — and is required before applications can compose.

## GPUI-only attributes: per-node hooks

GPUI-only surfaces never wrap whole trees. They are namespaced attributes on
one element. Hook values name GPUI types (handles, listeners, style closures),
so they can only be type-checked where the backend is known to be GPUI:

| Markup | `gpui:` attribute |
| --- | --- |
| `view!(gpui setup => …)` | Applied to the element through `rake::portable::gpui::NodeExt`. |
| `view!(zgx …)` | Skipped with one warning; the value is not expanded. |
| `view!(portable …)`, `#[rake::component]` | Compile error naming `view!(gpui …)` and `<native>`. |
| plain `view!` | Compile error: write the attribute without the prefix. |

This replaces the earlier plan to lower hooks generically to `NodeExt` calls
with a no-op `()` payload: a backend-generic `B` cannot accept a value whose
type only exists in GPUI. `NodeExt` is an extension trait on `Stateful<Div>`,
and `GpuiNodeExt` (`Backend::Ext`) stays empty.

Initial hook vocabulary (grow as migration demands):

| Attribute | Payload | Notes case |
| --- | --- | --- |
| `gpui:focus={&h}` | `FocusHandle` | `focus={&search_focus}` |
| `gpui:key-context="…"` | `&'static str`/expr | root `key-context="Fieldnotes"` |
| `gpui:on-key-down={…}` | GPUI key handler | `on:key-down={cx.listener(Self::key)}` |
| `gpui:on-click={…}` | GPUI click handler | replaces `cx.listener` 3-arg forms |
| `gpui:style={…}` | style closure | all `style={\|s\| …}` sites |
| `gpui:role={…}` | `accesskit::Role` | `role={gpui::accesskit::Role::Alert}` |
| `gpui:aria-label={…}` / `gpui:aria-*={…}` | dynamic ARIA | `aria-label={note.display_title()…}`, `aria-expanded` |
| `gpui:scroll` / `gpui:tab-navigation` | flags/handles | scroll regions, tab order |

### Render-fn sites are not migrated yet

`examples/notes`, `examples/view` and the other existing `view!` sites inside
`Render` stay on `expand_unified`. That emitter already builds GPUI elements
directly, so there is no shadow tree to remove, and moving a site onto the
portable vocabulary today would change its behaviour:

- no semantic roles for headings, landmarks, lists or paragraphs, and no
  heading typography;
- no paragraph text composition, `a`, `img`, `svg`, `hr`, `<view entity>`,
  `on:` action handlers or `disabled`;
- portable buttons take no keyboard focus and have no keyboard activation;
- the neutral class interpreter has no `hover:`, `focus-visible:` or
  `disabled:` variants and does not resolve `rake::theme!` names;
- portable nodes carry no inspection metadata, so the inspector and control
  protocol cannot see them.

Borrows and listeners are no longer obstacles (see below).
Migrating these sites needs either vocabulary parity or a decision to keep
the concrete GPUI emitter (see "Open decision for step 9").

## Render-context `view!` (non-component sites)

An ordinary `Render` implementation hosts portable markup like this:

```rust
let mut setup = rake::portable::gpui::setup(window, cx); // per-entity owner + ambient

rake::view!(gpui setup => …)
```

`setup(window, cx)` returns a `HostSetup`, which derefs to
`Setup<GpuiDirectBackend>`. Each entity gets one neutral owner, stored in a
GPUI `Global` keyed by `EntityId` and disposed through `cx.on_release`.
Dropping the `HostSetup` at the end of `render` sweeps state the pass no longer
built and subscribes the entity to every signal and memo read during the pass.

`view!(gpui …)` does not use the deferred `conditional`/`keyed` nodes. Those
closures are `'static` and re-run only on signal changes, so they cannot hold
`cx.listener` or borrows of `self`, and values read from plain fields would go
stale. Instead:

- `if`, `for` and `match` are ordinary Rust, evaluated by each render;
- a `for` row runs in `Setup::scope` keyed by its `id`, so component state
  follows the row across reorders and is dropped with it;
- expressions that name `setup` see the neutral `Cx`;
- `cx.listener` and `self` borrows work with no hoisting.

No snapshot-hoisting codemod is needed, so
`scripts/migrate-view-phase3.py` is unchanged.

## Cutover plan

Ordered, each step a reviewable PR; `function_components` bench (quick mode)
gates every GPUI-visible step — no regression beyond noise.

1. **This PR**: RFC + spike proving direct construction on GPUI and zgx.
2. **`rake-reactive`**: `Owner` identity (`Eq + Hash` or `Owner::id()`).
   Trivial, unblocks everything.
3. **`Backend` v2 in `rake-view-core`**: `Ambient`, `Ext`, `NAME`, `root`,
   `location` params, `ext` params, `Children<B>`, `Setup::new(cx, ambient)`.
   Update `ZgxBackend` (ambient `()`, ext `()`, eager `root`) and
   `expand_portable` emission; migrate `portable-counter` and in-crate tests.
4. **`GpuiDirectBackend` in `rake-gpui`**: land the spike implementation
   productionized — node entities, lazy materialization, registry, dirty sink,
   `DirectRoot`, `attach_events`/`apply_style` reuse. `PortableView`/
   `PortableRoot` remain for `GpuiBackend` until step 8.
5. **`view!(gpui => …)` selector** routes to `GpuiDirectBackend` through the
   same emitter; `view!(portable cx => …)` inside generic components works
   against v2 signatures.
6. **`#[rake::component]` portable path**: props, `Children<B>`, tracked props
   as memos, component tags in `expand_portable`, `B::root` wrapping. Migrate
   `examples/portable-counter*` leaves; add bench coverage.
7. **`rake::portable::gpui::setup(window, cx)`** + per-entity owner registry;
   codemod render-fn `view!` sites leaf-inward (kit → files → routing → notes →
   view). `scripts/migrate-view-phase3.py` gains the rewrites (snapshot
   hoisting, `gpui:` attr insertion is manual).
8. **`gpui:` hook namespace + `NodeExt`**; migrate `examples/notes` as the
   flagship; then `examples/view`.
9. **Delete** `PortableView`, `PortableRoot`, `GpuiBackend` (the v1 adapter)
   and `native_view!` residue, and share the emitters' front-end.
   `expand_unified` and `expand_zgx` stay (owner decision 2026-12-23).
   `rake::reactive` stays for non-view GPUI state.

## Owner decisions (2026-12-19)

- **zgx emitter staging accepted.** Steps 2-8 unify the GPUI and portable
  paths. `expand_zgx` stays as the zgx selector's emitter until a feature
  parity audit, and is folded into the shared emitter in step 9.
- **`gpui:` attribute prefix accepted** for GPUI-only per-node hooks.
- **Identity includes an occurrence counter and explicit scopes** (see
  "Identity when one `view!` site runs more than once per owner").
- Implementation proceeds with steps 2-4.

## Owner decisions (2026-12-23)

1. **Two backend-specific emitters stay.** `expand_unified` remains the
   full-featured GPUI emitter (`view!` and `view!(gpui => …)` for GPUI-native
   code: roles, links, images, focus, class variants, app theme names,
   inspector data). `expand_zgx` remains the zgx-native emitter
   (`view!(zgx => …)` reading zgx signals directly). The portable path
   (`view!(portable cx => …)`, and `#[rake::component]` generic in `B`) covers
   the shared subset. Portable markup no longer has to reach parity before
   anything is deleted, and parity grows where a second backend needs it.
2. **Keyed lists require `T: PartialEq`.** `Backend::keyed` items implement
   `PartialEq` (through `KeyedItem`). A row whose key is unchanged and whose
   item compares equal keeps what was built for it; a changed item under the
   same key rebuilds or updates the row under its retained owner, so no backend
   shows stale data and row state survives.

This closes the earlier "Open decision for step 9" with its first option.

### What the emitters share

One parser and grammar (`rake-view-syntax`), one selector routing in
`rake-macros`, one recovered-diagnostics check, the `<native>` child rule, and
the `for`-row and context-identifier front-end of the portable and `gpui`
lowerings. The emitters are not merged.

## Risks and open questions

1. **Re-render vs mount-once on GPUI.** This design re-runs construction per
   draw on GPUI (matching `expand_unified` today) while zgx stays
   mount-once + copy-out effects. *Recommendation:* accept the asymmetry — it
   is GPUI's native model — and revisit `Entity::cached`-style subtree
   memoization later if profiling shows render cost. The RFC's zero-cost
   requirement is about eliminating the shadow AST, which this does.
2. **`expand_zgx` unification.** (Closed 2026-12-23: the emitter stays.) The zgx lowering is 986 lines of
   `zgx::compose`-native emission with its own reactivity. *Recommendation:*
   route `view!(zgx => …)` through `ZgxBackend` in step 9 only after a
   vocabulary-parity audit; until then keep `expand_zgx` as a second emitter
   for the zgx selector. "One lowering" is satisfied for the portable/gpui
   paths first.
3. **`'static` closure captures.** Expression children and `gpui:` hooks
   capture render-scope values; non-`Copy` borrows of `self` fail. *Recommendation:*
   codemod hoists `.clone()` snapshots; document signals as the reactive
   escape. Acceptable for alpha.
4. **Registry cleanup.** Entries keyed by `(owner, location)` must not leak
   when owners dispose. *Recommendation:* keyed/conditional nodes purge
   entries for disposed row/branch owners; `DirectRoot` clears the map on
   entity release; add a debug assertion counting live entries.
5. **Notify batching.** One spawned task per effect notification may be
   wasteful under heavy signal churn. *Recommendation:* ship spawn-per-notify
   in the spike; if the bench shows overhead, add a `post_flush` drain to
   `BackendHooks`/`GpuiHooks` as a follow-up — the dirty-sink design already
   anticipates it.
6. **`function_components` benchmark.** It exercises `#[rake::component]`'s
   GPUI-native reactive path, not portable lowering. *Recommendation:* add
   portable variants of the cached/reorder/cycle scenarios in step 6 and gate
   both paths; the portable numbers should meet or beat the entity-component
   path since construction is direct.
7. **Component props/children generics.** `Children<B>` and prop types make
   component signatures `F<B>`-generic; monomorphization cost is per
   `(component, backend)` pair — fine for two backends. *Recommendation:* no
   action; revisit only if compile times regress.
8. **zgx ambient/thread-local.** `ZgxBackend` currently finds its runtime via
   `install_zgx_runtime` thread-local. *Recommendation:* keep it for the spike;
   give zgx a real `Ambient` (its `ZgxRuntime` handle) in step 3 so both
   backends share the `Setup::new(cx, ambient)` shape.

## Spike

This branch carries a compiling proof behind tests/examples only (not wired
into production `view!`):

- `crates/rake-gpui/src/portable_direct.rs` — `GpuiDirectBackend`
  (`View = AnyElement`) implementing the portable `Backend` v1 signatures
  directly: `div()` construction for containers/text/buttons, `BoundTextNode` /
  `KeyedRowsNode` / `ConditionalNode` GPUI entities for reactive nodes, lazy
  `RenderOnce` materialization, neutral-effect invalidation through
  `install_direct_app`, and `DirectRoot` re-running construction per draw.
- Because v1 signatures carry no `SourceLocation`, the spike keys its node
  registry by `(owner, ordinal)` — a per-owner construction counter reset by
  `DirectRoot`/node renders before each pass. This is the spike-only stand-in
  for the `(owner, location)` keys the production trait grows in step 3; the
  ordinal scheme is what the RFC's `location` parameters replace.
- `examples/portable-counter` gains `DirectLeaf` + `direct_leaf_setup`, one
  component source whose `view!(portable cx => ...)` lowers through
  `expand_portable` and instantiates on both backends. The setup/view split
  mirrors the two-phase shape step 6 gives `#[rake::component]`.
- `#[gpui::test]` coverage in `portable_direct.rs` mounts the leaf on GPUI and
  asserts bound text, keyed rows, and conditional branches update on signal
  writes, and that a forced root rebuild reuses retained owners/entities
  (no disposal churn). `crates/rake-zgx/tests/direct_lowering.rs` mounts the
  same leaf on `ZgxBackend` headlessly and asserts scene text updates.
- Environment note: the `rake-zgx` workspace needs `libdbus-1` for
  `zgx-desktop`; devbox has the runtime lib but no `-dev` package, so the
  spike verification used a user-space `dbus-1.pc` + `libdbus-1.so` symlink
  under `~/.local` (`PKG_CONFIG_PATH=$HOME/.local/lib/pkgconfig`). CI images
  already carry the dev package.
