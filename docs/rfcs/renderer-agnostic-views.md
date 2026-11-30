# RFC: renderer-agnostic views

- Status: draft
- Author: design sub-agent
- Date: 2026-11-30
- Prototype: `examples/portable-counter` (GPUI) and `examples/portable-counter-zgx` (zgx), backed by experimental unpublished `crates/rake-view-portable` code

## Summary

Rake applications should write portable components and `view!` markup once. Components are compiled with static backend polymorphism; the application leaf instantiates them with `GpuiBackend`, `ZgxBackend`, or a later backend. Backend features may make implementations available, but they must never change the meaning of `rake::view!` through Cargo feature unification.

GPUI remains the reference backend and the zero-cost target: a GPUI instantiation lowers to GPUI builder/entity operations with static dispatch and no retained shadow tree. zgx instantiations lower to zgx's retained regions and signals. Backend-native APIs remain available through explicit escape hatches.

The prototype proves the riskiest part of the recommendation: one application function can be generic over a statically dispatched backend trait and can instantiate unchanged on GPUI and zgx. It deliberately implements only a counter, signal-driven text, keyed rows, and a small theme/style subset. It does not implement the production `view!` compiler, fine-grained neutral reactivity, widgets, or conformance suite proposed here.

## Goals and non-goals

Goals:

- One portable component source for renderers with statically known output types.
- A later backend is added by implementing backend contracts and registering its conformance harness; applications and other backends do not change.
- No runtime renderer detector, shadow vdom, or mandatory object dispatch on GPUI.
- GPUI Kit remains available as a clearly marked GPUI-only layer.
- zgx and GPUI can be compiled and tested together when their dependency constraints allow it.

Non-goals:

- Mobile backends.
- Runtime switching of an already mounted tree.
- Making every GPUI feature portable. Rare or backend-specific capabilities are explicit capabilities or escape hatches.
- Full implementation in this RFC branch.

## 1. Backend selection mechanism

### Options compared

| Option | Strengths | Costs |
| --- | --- | --- |
| **(a) Mutually exclusive Cargo features choose one lowering** | Familiar application switch; simple macro dispatch; zero-cost | Fights additive feature unification. `compile_error` on pairs avoids silent corruption but makes workspace builds and two examples in one resolution fragile. A library must never enable a backend feature, a rule Cargo cannot enforce. `cargo test` cannot cover two backends in one invocation. |
| **(b) `--cfg rake_backend="..."` or build-script config** | Non-additive explicit global selection; additive optional dependencies can coexist; zero-cost and source-compatible markup | Poor discovery and rust-analyzer ergonomics; `RUSTFLAGS` invalidates wide build caches; config can diverge between editor and terminal; still one active lowering per compilation, so backend matrices need separate invocations. Build-script cfgs do not naturally control downstream proc-macro expansion. |
| **(c) Code generic over a backend/renderer trait** | Correct Rust composition model. Both backends can coexist in one binary and one `cargo test`. Static dispatch is zero-cost in principle. Backend selection is ordinary type instantiation at the application leaf. A third backend implements traits without changing applications or other backends. | Genericity infects component, children, event, context, and resource types. Compiler errors can be worse. The `view!` compiler must lower to neutral trait calls rather than backend-native concrete calls. Migration is larger than flipping a feature. |
| **(d) Runtime-neutral retained tree reconciled by each backend** | Smallest apparent application migration; selection can be runtime or leaf-only; one concrete tree type | Mandatory allocation/translation and a second ownership model. Correctly preserving GPUI element state, focus, cached layout, text editing, native entities, and zgx retained subscriptions duplicates the hardest parts of both renderers. Not zero-cost on GPUI. |

### Recommendation: static backend polymorphism (c)

Use **backend-generic portable views**. Cargo features and cfgs may control whether backend crates are built, but not the semantics of `view!`.

An application author writes portable code once:

```rust
use rake::portable::{Backend, Setup};

#[rake::component]
fn Counter<B: Backend>(start: i32, cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(start);
    let doubled = cx.memo(move |cx| count.get(cx) * 2);

    rake::view! { cx =>
        <section class="flex flex-col gap-2 p-4">
            <p>"Count: " {count} " · doubled: " {doubled}</p>
            <button
                id="increment"
                aria-label="Increment counter"
                on:click={move |cx| count.update(cx, |value| *value += 1)}
            >
                "Increment"
            </button>
        </section>
    }
}
```

The leaf selects the concrete backend at the mount boundary:

```rust
// GPUI leaf
let root = Counter::<rake::backend::gpui::Backend>::instantiate(props);

// zgx leaf
let root = Counter::<rake::backend::zgx::Backend>::instantiate(props);
```

An application template can make this a one-line type alias or a leaf-only feature that selects the alias. That alias is not a macro-semantics feature. Enabling several backend implementation crates in one dependency graph is valid; only the leaf's chosen type determines what runs.

`view!` expansion changes from direct concrete construction to static trait construction:

```rust
// Before, GPUI-only expansion shape:
rake::gpui::div().id(id).flex().child(...)

// After, portable expansion shape:
<B as rake::portable::Backend>::container(
    cx,
    ContainerSpec::column().id(id),
    Children::new([...]),
)
```

The optimizer can inline a backend implementation because the concrete `B` is known at the leaf. GPUI continues to construct frame-time GPUI elements; zgx constructs retained zgx regions. No object-safe tree or mandatory shared type erasure is required. Where a heterogeneous child type is unavoidable, backends choose their existing native type-erasure point (`AnyElement` for GPUI, `View` for zgx), rather than imposing a common one.

Trade-offs accepted:

- Migration is not zero-cost. The markup grammar can remain source-compatible for the portable subset, but signatures gain `B` and event/context types become neutral.
- Macros must produce good errors. Expansion should preserve authored spans, use small helper traits, and avoid exposing large inference failures where possible.
- Rust-analyzer sees one generic implementation rather than one globally selected expansion. This is normally better than cfg-switching, but concrete backend errors still require the leaf instantiation.

Lexical `rake_zgx::view!` remains transitional until zgx implements the portable contract. A cfg-selected compatibility macro may be generated for old GPUI apps, but it is not the portable architecture.

## 2. Neutral reactive model

Create `rake-reactive`, a GPUI-free crate containing the ownership and dependency semantics of signals, memos, effects, resources, context, cleanup, and component lifetimes. It defines the semantic model once; backends provide scheduling, storage adapters, and invalidation.

### API shape

The app-facing API intentionally resembles today's experimental GPUI API:

```rust
fn settings<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let theme = cx.context::<Signal<Theme>>();
    let query = cx.signal(String::new());
    let results = cx.resource(move |cx| {
        let query = query.get(cx);
        async move { search(query).await }
    });

    cx.effect(move |cx| {
        let dark = theme.get(cx).dark;
        cx.on_cleanup(move || restore_system_appearance(dark));
    });

    rake::view! { cx => <SearchResults results={results}/> }
}
```

Required semantics:

- `Signal<T>` and `Memo<T>` are cheap cloneable handles with generational identity. Copyability is an implementation goal but not a semantic requirement; zgx's native handles are cloneable `Rc`s today.
- Reads inside render, memo, effect, and resource-input computations are tracked. Dependency sets are replaced when branches change.
- `set`, `update`, and equality-checked `set_if_changed` notify only affected observers. Disposed handles are inert for writes and clearly diagnosed for reads.
- Memos require `PartialEq` for change suppression unless explicitly marked `memo_unchecked`.
- Effects run after mount/update in backend order, can register cleanup, and cleanup runs before replacement and exactly once at unmount.
- Resources capture synchronous inputs before creating the future. Changing inputs cancels the previous generation. Completion after owner disposal is ignored. Blocking work never runs on the UI thread.
- Context is typed, scoped to the portable component ancestry, and distinct from backend globals. Providing a signal makes descendants reactive; providing a plain value is mount-time data.
- Component-local async work is owned by the component owner. Dropping the owner cancels the work. Backend executors supply only `spawn_local` and cancellation primitives.

### GPUI mapping without regression

The first GPUI implementation should adapt the existing implementation rather than rewrite it:

- `Signal<T>` continues to resolve to typed GPUI `Entity<T>` storage through the current generational registry.
- Existing dependency collection and subscription replacement logic moves behind neutral traits. Render subscriptions still notify the owning GPUI entity; observer entities still implement memo/effect/resource recomputation.
- `cx.spawn` continues to use GPUI foreground tasks, with owner retention/cancellation semantics unchanged.
- Cached layout behavior remains a GPUI capability. The portable component macro emits the same definite-size metadata where it can prove it; GPUI consumes it. Other backends ignore it.
- `Signal::entity` is not portable. It moves to `rake::backend::gpui::SignalExt` as an escape hatch.

The parity gate is behavioral: existing `experimental-reactive` tests and benchmarks for invalidation granularity, memo chains, branching dependencies, async cancellation, caching, and ownership counts must pass without regressions outside agreed noise.

### zgx mapping

zgx already has fine-grained single-threaded signals and effects. A zgx adapter can either wrap `zgx::reactive::Signal` directly or use the neutral runtime store and schedule observer flushes through zgx. The contract requires:

- signal writes flush through zgx's effect ordering and batching;
- retained conditional and keyed regions subscribe only to the computations they evaluate;
- region disposal drops subscriptions, constructors, event handlers, and owner cleanups;
- async component work is submitted to zgx's task runner and cancelled with its owning region.

The neutral semantics must not force GPUI's entity-notification model onto zgx. zgx may update one text node where GPUI re-renders an owning component. Those are different implementation granularities with the same observable output.

### Component setup/render, identity, and compounds

`#[rake::component]` keeps setup/render separation:

- statements before the final expression run once for a mounted owner;
- the final expression is the portable view description;
- props are typed builder fields as today; `#[prop(track)]` becomes a memo input;
- children and slots are backend-generic factories (`Children<B>`, `Slot<T, B>`), not GPUI `AnyElement` or zgx `View` aliases;
- stable identity is `(caller parent path, explicit id/key, component type)`. Loop position is never identity;
- removing a branch or key drops the owner and its cleanup/tasks. Reinsertion creates a new owner unless a backend-specific cache explicitly retains it.

Compound components use the same generic parameter:

```rust
#[rake::component]
fn Tabs<B: Backend>(children: Children<B>) -> B::View { /* ... */ }

#[rake::component]
fn Tab<B: Backend>(title: SharedText, children: Children<B>) -> B::View { /* ... */ }
```

The macro must stop embedding GPUI concrete types in generated props. Backend-native slot types are available only inside explicit backend escape hatches.

## 3. Neutral element, style, and event vocabulary

### Primitive vocabulary

The initial portable subset is deliberately small and corresponds to capabilities both current backends can implement honestly:

| Category | Portable primitives |
| --- | --- |
| Containers | `div`/section/article/list/list-item, row/column flex behavior, semantic roles where supported |
| Text | paragraph, headings h1-h6, plain inline runs `span`/`strong`/`em`/`br`; rich text initially a capability |
| Controls | button, text input, textarea, checkbox/radio only after backend implementations exist |
| Collections | keyed lists, conditional/match regions; virtual lists are a capability |
| Media | image and SVG as capabilities, because zgx phase 2 rejects them today |
| Embedding | `native` escape-hatch node, never part of the portable baseline |

### Style subset

Every backend must support these style properties or the conformance suite must prove a faithful layout/paint equivalent:

- flex direction, wrap, grow/shrink/basis, alignment, justification, gaps;
- width/height/min/max in logical pixels, root-relative units, fractions/percent;
- padding, margin, overflow hidden, visibility;
- background/foreground/border colors, border width, radius, opacity;
- font family, weight, logical text size, line height, alignment, wrapping, truncation;
- cursor and selected text color where the platform exposes them.

Class names remain the shared validated utility grammar. Parsing stays backend-neutral. Each backend lowering maps a validated utility to its native style representation. Unsupported utilities are compile errors in the portable subset, never silent omissions.

### Capabilities

Optional capabilities are explicit and named: `scroll`, `shadow`, `rich-text`, `image`, `svg`, `virtual-list`, `menu`, `tooltip`, `drag-drop`, `accessibility-detail`, `inspection`. A backend advertises them through associated marker types/constants and its lowering plugin.

Portable-only markup should compile on every conforming backend. Capability use has two forms:

1. **Required capability:** the component declares a trait bound such as `B: SupportsImages`. Misuse fails at compile time when the leaf instantiates it.
2. **Degrading capability:** the author writes a fallback with `if B::capabilities().has(Capability::Shadow)` or backend-cfg'd regions. Runtime degradation is explicit, never automatic silent disappearance.

Compile-time capability detection inside an otherwise unbounded generic function is an open design problem: a macro expansion cannot retroactively add a trait bound to the outer function. The component macro can infer and generate bounds for macro-written components; handwritten generic functions must state the bound themselves. This is preferable to pretending every backend supports the least common denominator.

### Events

Portable events use owned neutral data and one context type:

```rust
pub struct ClickEvent {
    pub modifiers: Modifiers,
    pub position: Point,
    pub button: PointerButton,
}

pub enum KeyEventKind { Down, Up }
pub struct KeyEvent {
    pub kind: KeyEventKind,
    pub key: Key,
    pub modifiers: Modifiers,
    pub text: Option<SharedText>,
}
```

Handlers accept zero arguments for simple activation or `(event, cx)` for control:

```rust
on:click={move || increment()}
on:key-down={move |event, cx| if event.key == Key::Escape { close(cx) }}
```

The lowering translates GPUI's `(event, window, app)` handlers and zgx's `EventContext` into this shape. Backend-only data stays in backend extension traits. Events not meaningful on a backend are either capability-gated or documented as never emitted; they must not be silently dropped when the platform can produce them.

## 4. Theme and widgets

### Neutral theme tokens

Create `rake-theme`, independent of GPUI, zgx, and `rake-ui` elements:

```rust
pub struct Theme {
    pub colors: ColorTokens,
    pub spacing: SpacingTokens,
    pub radii: RadiusTokens,
    pub typography: TypographyTokens,
    pub motion: MotionTokens,
}

pub struct ColorTokens {
    pub surface: Color,
    pub surface_raised: Color,
    pub ink: Color,
    pub ink_muted: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub focus: Color,
    pub danger: Color,
}
```

`Color` is a documented linear/sRGB representation plus alpha, not a GPUI `Rgba`. `Length`, `Radius`, `FontWeight`, `Duration`, and `Easing` are similarly neutral. Each backend has a conversion module (`Color -> gpui::Hsla/Rgba`, `Color -> zgx::scene::Color`) and text measurement conversion where needed.

Theme installation is backend-specific because the invalidation mechanism differs, but the token value and class resolution are shared. Themed classes (`bg-surface`, `text-ink`, `rounded-control`, `text-body`) resolve to token lookups before backend conversion. Dynamic theme replacement invalidates subscribers; backends may choose whole-window invalidation before implementing granular style invalidation.

### Widgets on portable primitives

`rake-ui` splits into:

- `rake-ui-core`: backend-neutral props, behavior state machines, keyboard/focus logic, theme token use, accessibility contract;
- `rake-ui` portable widgets generic in `B` and built from portable primitives;
- `rake-ui-gpui` (or a retained GPUI module): GPUI-native input/editor widgets and optimizations that cannot yet be portable;
- backend adapter modules for native text editing, images, menus, and inspection.

A portable button should be behavior-neutral but rendering-generic:

```rust
pub fn button<B: Backend>(
    props: ButtonProps,
    cx: &mut ComponentCx<B>,
) -> B::View {
    rake::view! { cx =>
        <button class="px-3 py-2 rounded-control bg-accent text-accent-ink">
            {props.label}
        </button>
    }
}
```

### GPUI Kit boundary

GPUI Kit is explicitly GPUI-only. It is not a portable widget backend and must never become the default dependency of portable views. Uses are contained:

```rust
#[cfg(rake_backend_gpui)]
fn inspector_panel() -> gpui::AnyElement { /* GPUI Kit */ }

fn portable_panel<B: Backend>() -> B::View {
    // portable fallback used by zgx and later backends
}
```

A better encapsulation is a backend extension trait:

```rust
trait InspectorWidgets: Backend {
    fn kit_panel(&mut self, cx: &mut Self::Cx) -> Self::View;
}
```

Only GPUI implements it. Application shells that call it are bounded on `InspectorWidgets`; shells that must remain portable accept a portable fallback widget. Any direct GPUI entity/Kit type in a public portable component API is a portability bug.

## 5. Escape hatches

Each backend exposes its native view type through associated types and explicit conversion:

```rust
trait Backend {
    type NativeView;
    fn embed_native(native: Self::NativeView) -> Self::View;
}
```

Examples:

- GPUI: embedding an `Entity<T: Render>` or an already-built element;
- zgx: embedding a `zgx::compose::View` or a zgx component;
- future backend: its own retained/native object.

Costs and rules:

1. The embedding component is no longer portable unless the native construction is cfg'd or behind a capability trait.
2. Identity, focus, cleanup, and accessibility ownership transfer to the backend embedding contract; portable reconciliation must not assume it can inspect native children.
3. Native slots in portable component props are forbidden except behind `#[rake::native]` or an explicitly backend-bounded API.
4. Escape hatches are audit points. The linter should report them in portability mode and require a reasoned suppression or a fallback.

This is the supported path for GPUI Kit, editors, GPU surfaces, platform-native controls, and early backend-specific experiments.

## 6. Backend contract and conformance

### Crate layout

Proposed implementation crates:

- `rake-view-syntax`: shared parser, class validation, spans, and backend-independent diagnostics (already present);
- `rake-reactive`: neutral reactive semantics and owner model;
- `rake-view`: neutral elements, style/event types, backend traits, component macro support;
- `rake-view-macros`: one `view!`/component compiler that emits backend-generic trait calls;
- `rake-gpui`: GPUI backend implementation and GPUI escape hatches;
- `rake-zgx`: zgx backend implementation and zgx escape hatches;
- `rake-view-conformance`: reusable test harness instantiated by each backend.

`rake-core` remains UI-independent. It continues to own routing, commands, services, storage, checkpoints, managed tasks, quit, and local control.

### Backend traits

The exact traits should be split to avoid one impossible trait, but the contract covers:

```rust
pub trait Backend: 'static {
    type View;
    type Cx;
    type NativeView;
    type Theme;
    type TextMeasure;

    fn capabilities(&self) -> Capabilities;
}

pub trait WindowBackend {
    type Host: rake_core::router::WindowHost;
    fn event_loop(&self) -> EventLoopHandle;
}

pub trait RouteBackend<R: Route> {
    type Mount: RouteMount<R>;
}

pub trait ReactiveHost {
    fn spawn_local(&self, owner: Owner, future: LocalBoxFuture<'static, ()>);
    fn invalidate(&self, owner: Owner);
    fn defer(&self, callback: Box<dyn FnOnce(&mut dyn AppCx)>);
}

pub trait InspectionProvider {
    fn capture(&self) -> BackendInspectionCapture;
    fn pick(&self, point: Point) -> Option<NodeRef>;
    fn unsupported_operations(&self) -> UnsupportedOperations;
}

pub trait ReloadHooks {
    fn quiesce(&self) -> LocalBoxFuture<'static, ()>;
    fn reattach(&self, checkpoint: EntryCheckpoint) -> ReloadOutcome;
}
```

Text measurement is a capability trait rather than a mandatory lowest-common API. Backends that cannot measure identically must say so; style/layout conformance tests use tolerated metrics where font shaping differs.

### Shared conformance suite

Every backend publishes a harness implementing `ConformanceBackend`. The shared suite covers:

1. static primitive construction and accessibility names;
2. signal/memo/effect ordering, branch dependency replacement, batching, cleanup, disposal;
3. resource cancellation, retry, stale-generation rejection, latest-value behavior;
4. keyed add/remove/reorder state retention and duplicate-key diagnostics;
5. conditional/match branch ownership;
6. style/layout golden cases in the portable subset;
7. click/key/pointer/focus/input event normalization;
8. context inheritance through compound components and interruption at native boundaries;
9. mount/presentation/disposal ordering through `RouteMount` and `WindowHost`;
10. checkpoint capture/restore and reload reattachment hooks where claimed;
11. unsupported capability behavior and inspection metadata.

The suite runs headlessly wherever possible. GPUI uses `view-test-support`; zgx needs a headless scene harness rather than opening windows. Native smoke tests remain per-platform and are not substitutes for conformance.

## 7. Migration

Migration is staged so existing GPUI applications keep compiling:

1. Keep today's `rake::view!` GPUI lowering as `rake::gpui_view!` internally and as the default compatibility expansion during the transition.
2. Introduce `rake::portable::view!` first. New portable code uses it explicitly while component signatures migrate.
3. When portable parity is reached, make `rake::view!` mean portable markup in a major/editioned API change. Keep `rake::gpui_view!` for GPUI-only output.
4. Fold `rake_zgx::view!` into the zgx implementation of the unified lowering. Keep it as a deprecated alias that produces zgx-native output for one release, with a warning naming `rake::view!`.
5. Provide a codemod for mechanical changes: add `B: Backend`, replace GPUI context types in portable components, convert children/slots to `Children<B>`, move `Signal::entity` uses to `gpui::SignalExt`, and split GPUI-only markup behind escape hatches.

The portable markup subset is intended to be textually source-compatible: elements, attributes, class syntax, control flow, keyed loops, and component tags keep their current spelling. Code requiring GPUI handles, typed GPUI actions, direct `Entity` values, GPUI-only style closures, or three-argument event handlers is not portable and receives targeted diagnostics naming the escape hatch.

Examples migrate before applications: `examples/view` remains the GPUI capability showcase, while a smaller portable example matrix compiles the same component for every backend.

## 8. Phased plan

Sizes are rough implementation sizes, including tests but not upstream zgx/GPUI changes.

| Phase | Size | Dependencies | Deliverable |
| --- | ---: | --- | --- |
| 0. RFC prototype | S | none | This branch's generic trait prototype on GPUI/zgx. |
| 1. Neutral reactive core | M | none | `rake-reactive` owner/signal/memo/effect/resource semantics with headless tests. GPUI adapter parity benchmarks. |
| 2. Portable backend traits and primitives | M | phase 1 | `rake-view` type vocabulary, minimal static-dispatch GPUI/zgx adapters, keyed/conditional contract. |
| 3. Unified `view!` compiler | L | phases 1-2 | One macro parses existing syntax and emits backend-generic construction with spans/diagnostics. Legacy GPUI lowering remains available. |
| 4. zgx adapter parity | M | phases 1-3 | zgx retained-region lowering, signal/effect bridge, task cancellation, mount/disposal tests. |
| 5. Neutral theme | M | phase 2 | `rake-theme`, backend conversion, theme-token classes, invalidation semantics. |
| 6. `rake-ui` portable widgets | L | phases 3-5 | Buttons, text, containers, simple inputs/lists on portable primitives; GPUI-native widgets isolated. |
| 7. Conformance suite | M | phases 1-4 | Shared headless suite instantiated by GPUI and zgx in CI matrices. |
| 8. Migration tooling and examples | M | phases 3-7 | Codemod, example migration, deprecation warnings, documentation. |
| 9. Third-backend readiness review | S | phases 1-8 | Implement a tiny throwaway/test backend outside the tree or in CI-only fixtures; fix contract leaks before accepting a real backend. |

Dependencies intentionally put reactivity before macro unification: the hardest semantic mismatch is not parsing but ownership/invalidation. Theme and widgets wait until there is a real neutral primitive surface.

## Prototype notes and lockfile constraint

The prototype uses static trait dispatch, the recommended mechanism. `examples/portable-counter/src/lib.rs` contains the only application view implementation. The GPUI binary instantiates `GpuiBackend`; the zgx binary instantiates `ZgxPortableBackend`. No zgx crate, zgx-taffy, or zgx-specific wgpu dependency entered the main `Cargo.lock`: the zgx binary remains in the separate `crates/rake-zgx` workspace because upstream zgx currently conflicts with the main dependency resolution.

This separation means the prototype cannot literally be launched from one Cargo workspace command with one feature flag. That is a lockfile/upstream constraint, not a consequence of the recommended selection model. The shared library compiles without either backend; the leaf crates choose their backend type explicitly.

## Open questions for the owner

1. Is backend-generic component syntax (`B: Backend`, `Setup<B>`, `Children<B>`) acceptable as the long-term authoring model, or should Rake prefer a cfg-selected compatibility facade despite weaker composition?
2. Should capability misuse be compile-time whenever possible even though handwritten generic functions must declare explicit capability bounds, or should degrading capabilities default to runtime fallback?
3. Can zgx upstream relax the exact Linux `blocking = 1.6.2` pin and the zgx-taffy/wgpu fork constraints enough for one workspace/lockfile? If not, is a permanently nested zgx workspace acceptable?
4. What exact color space, alpha representation, font units, and text-measurement tolerance should portable theme/layout contracts use?
5. Should neutral signals be required to be `Copy` (generational runtime slots in every backend) or merely cheap `Clone` handles so zgx can wrap its native `Rc` signals directly?
6. Which existing GPUI caching behavior is semantic versus a backend optimization? In particular, should portable markup expose explicit cache hints or leave caching entirely to GPUI?
7. Are GPUI typed actions/keymaps part of the portable baseline, a capability, or permanently GPUI-specific?
8. Should browser/WebGPUI be treated as another backend in this same contract, or as a platform target of the GPUI backend as it is today?
9. What deprecation window is acceptable for lexical `rake_zgx::view!` and for changing the meaning of `rake::view!`?
10. Who owns zgx upstream changes needed for headless conformance, inspection, continuous host visibility, and reload quiescence?
