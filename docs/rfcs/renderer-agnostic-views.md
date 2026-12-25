# RFC: renderer-agnostic views

- Status: draft
- Author: design sub-agent
- Date: 2026-11-30
- Prototype: branch `t3/portable-prototype` (`examples/portable-counter` and `examples/portable-counter-zgx`, backed by experimental unpublished `crates/rake-view-portable` code); intentionally not included in this docs-only RFC branch

## Summary

Rake applications should write portable components and `view!` markup once. Components are compiled with static backend polymorphism; the application leaf instantiates them with `GpuiBackend`, `ZgxBackend`, or a later backend. Backend features may make implementations available, but they must never change the meaning of `rake::view!` through Cargo feature unification.

GPUI remains the reference backend and the zero-cost target: a GPUI instantiation lowers to GPUI builder/entity operations with static dispatch and no retained shadow tree. zgx instantiations lower to zgx's retained regions and signals. Backend-native APIs remain available through explicit escape hatches.

The prototype proves that one application function can be generic over a statically dispatched backend trait and can instantiate unchanged on GPUI and zgx. It deliberately implements only a counter, signal-driven text, keyed rows, and a small theme/style subset. It calls backend methods directly rather than using production `view!`/`#[rake::component]` lowering, so the macro-authored path remains unproven and is a phase-1 gate. It does not implement fine-grained neutral reactivity, widgets, or the conformance suite proposed here.

## Goals and non-goals

Goals:

- One portable component source for renderers with statically known output types.
- A later backend is added by implementing backend contracts and registering its conformance harness; applications and other backends do not change.
- No runtime renderer detector, shadow vdom, or mandatory object dispatch on GPUI.
- GPUI Kit remains available as a clearly marked GPUI-only layer.
- zgx and GPUI can be tested in their respective workspaces; a single workspace/lockfile is desirable but not a blocker while zgx upstream constraints remain.

Non-goals:

- Mobile backends.
- Runtime switching of an already mounted tree.
- Making every GPUI feature portable. Rare or backend-specific capabilities are explicit capabilities or escape hatches.
- Full implementation in this RFC branch.

## Decisions

1. **Backend-generic authoring is accepted.** Static backend polymorphism is the selection mechanism. Portable components use explicit generics such as `<B: Backend>`, `Setup<B>`, and `Children<B>`; the application leaf chooses the concrete backend type. Cargo features may make backend implementations available, but they never change `view!` semantics.
2. **Unsupported capabilities degrade rather than fail.** Portable markup that uses a valid style, class, element, or capability unsupported by the selected backend still compiles. At runtime the backend skips that item and logs a warning through Rake's logging/diagnostics. The warning is deduplicated per authored source location, using the macro-preserved span, and names the backend, the unsupported item, and the file:line. Authors who want a deliberate fallback can query capabilities explicitly, for example `B::supports(Capability::Shadow)`; typed native escape hatches remain unchanged.
3. **zgx keeps its nested workspace and own `Cargo.lock` for now.** Relaxing upstream zgx pins and forks is a later upstream ask, not a blocker for this design.
4. **There is no deprecation window.** Rake is in alpha, so `rake::view!` switches directly to backend-generic lowering when the unified macro lands. `rake_zgx::view!` is removed at that point rather than kept as an alias, and the GPUI-only lowering is not retained as a compatibility path. Existing in-repo GPUI applications and examples migrate in the same phase as the unified macro. *Superseded by decision 5 for the emitters; `rake_zgx::view!` stays removed.*
5. **Two backend-specific emitters stay** (2026-12-23). `expand_unified` remains the full-featured GPUI emitter behind `view!` and `view!(gpui => …)` (roles, links, images, focus, class variants, app theme names, inspector data). `expand_zgx` remains the zgx-native emitter behind `view!(zgx => …)`, reading zgx signals directly. The portable path (`view!(portable cx => …)`, `#[rake::component]` generic in `B`) covers the shared subset, and it no longer has to reach parity before anything is deleted.
6. **Keyed lists require `T: PartialEq`** (2026-12-23). A row whose key is unchanged and whose item compares equal is retained; a changed item under the same key rebuilds or updates the row under its retained owner, so no backend shows stale data.

## 1. Backend selection mechanism

### Options compared

| Option | Strengths | Costs |
| --- | --- | --- |
| **(a) Mutually exclusive Cargo features choose one lowering** | Familiar application switch; simple macro dispatch; zero-cost | Fights additive feature unification. `compile_error` on pairs avoids silent corruption but makes workspace builds and two examples in one resolution fragile. A library must never enable a backend feature, a rule Cargo cannot enforce. `cargo test` cannot cover two backends in one invocation. |
| **(b) `--cfg rake_backend="..."` or build-script config** | Non-additive explicit global selection; additive optional dependencies can coexist; zero-cost and source-compatible markup | Poor discovery and rust-analyzer ergonomics; `RUSTFLAGS` invalidates wide build caches; config can diverge between editor and terminal; still one active lowering per compilation, so backend matrices need separate invocations. Build-script cfgs do not naturally control downstream proc-macro expansion. |
| **(c) Code generic over a backend/renderer trait** | Correct Rust composition model. Both backends can coexist in one binary and one `cargo test`. Static dispatch is zero-cost in principle. Backend selection is ordinary type instantiation at the application leaf. A third backend implements traits without changing applications or other backends. | Genericity infects component, children, event, context, and resource types. Compiler errors can be worse. The `view!` compiler must lower to neutral trait calls rather than backend-native concrete calls. Migration is larger than flipping a feature. |
| **(d) Runtime-neutral retained tree reconciled by each backend** | Smallest apparent application migration; selection can be runtime or leaf-only; one concrete tree type | Mandatory allocation/translation and a second ownership model. Correctly preserving GPUI element state, focus, cached layout, text editing, native entities, and zgx retained subscriptions duplicates the hardest parts of both renderers. Not zero-cost on GPUI. |

### Decision: static backend polymorphism (c)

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

Lexical `rake_zgx::view!` remains only until the unified lowering lands; it is then removed without an alias. A cfg-selected compatibility macro for old GPUI applications is not part of the target architecture.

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

- `Signal<T>` and `Memo<T>` have generational identity and must be cheap to pass. Whether they are `Copy` generational slots or merely cheap `Clone` handles remains open because zgx's native handles are cloneable `Rc`s today.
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
- The semantic status of GPUI cached layout remains open. The design must identify which behavior is a portable contract and which is a GPUI-only optimization before committing macro metadata.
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
| Controls | button; checkbox, switch and link as roles on an element with a handler; text input and textarea once backends implement them |
| Collections | keyed lists, conditional/match regions; virtual lists are a capability |
| Media | image and SVG as capabilities, because zgx phase 2 rejects them today |
| Embedding | `native` escape-hatch node, never part of the portable baseline |

### Style subset

The portable style contract starts with these properties. A backend should implement them or prove a faithful layout/paint equivalent; when it cannot, valid uses degrade through the skip-and-warn rule rather than failing compilation:

- flex direction, wrap, grow/shrink/basis, alignment, justification, gaps;
- width/height/min/max in logical pixels, root-relative units, fractions/percent;
- padding, margin, overflow hidden, visibility;
- background/foreground/border colors, border width, radius, opacity;
- font family, weight, logical text size, line height, alignment, wrapping, truncation;
- cursor and selected text color where the platform exposes them.

Class names remain the shared validated utility grammar. Parsing stays backend-neutral. Malformed or unknown utilities remain authoring errors, but a valid utility unsupported by the selected backend is not a compile error: the backend skips it at runtime and emits the deduplicated warning described in Decisions. The omission must be visible in diagnostics and inspection metadata, never silent.

### Capabilities

Optional capabilities are explicit and named: `scroll`, `shadow`, `rich-text`, `image`, `svg`, `virtual-list`, `menu`, `tooltip`, `drag-drop`, `accessibility-detail`, `inspection`. A backend advertises them through a capability query such as `B::supports(Capability::Shadow)` and exposes the result in inspection metadata.

Portable-only markup compiles on every conforming backend even when it uses a capability that backend lacks. There is no default compile-time capability bound and no compile-time "required capability" form in portable markup. Instead:

1. the unified lowering preserves the authored span for every style, class, element, event, and capability use;
2. backend lowering emits code that checks support at runtime;
3. unsupported items are skipped by that backend;
4. the backend logs one warning per authored source location through Rake's logging/diagnostics, naming the backend, the unsupported item, and the file:line;
5. repeated re-renders or reconciliations at that same source location do not repeat the warning.

The degradation rule applies to valid portable vocabulary only. Syntax errors, misspelled/unknown utilities, type errors, and malformed component use remain compile-time diagnostics.

Authors who want a deliberate fallback write it explicitly:

```rust
if B::supports(Capability::Shadow) {
    shadowed_card(cx)
} else {
    outlined_card(cx)
}
```

A backend-specific requirement can still be expressed by choosing a typed native escape hatch or a nonportable API boundary. That is an explicit authoring choice, not the default behavior of portable markup.

### Events

Portable events use owned neutral data and one context type:

```rust
pub struct ClickEvent { pub modifiers: Modifiers, pub position: Point, pub button: PointerButton }
pub struct PointerEvent { pub modifiers: Modifiers, pub position: Point, pub button: Option<PointerButton> }
pub struct KeyEvent { pub kind: KeyEventKind, pub key: Key, pub modifiers: Modifiers, pub text: Option<String>, pub repeat: bool }
pub struct FocusEvent {}
pub struct InputEvent { pub text: String }
```

| Markup | Event | Elements | Runs when | Bubbles |
| --- | --- | --- | --- | --- |
| `on:click` | `ClickEvent` | containers, buttons | primary click, or Enter and Space on a focused control | yes |
| `on:secondary-click` | `PointerEvent` | containers, buttons, inputs | secondary press and release on the element | yes, the innermost handler answers |
| `on:key-down`, `on:key-up` | `KeyEvent` | containers, buttons, inputs | a key while focus is here or inside | yes |
| `on:pointer-down`, `on:pointer-up` | `PointerEvent` | containers, buttons, inputs | any button is pressed or released | yes |
| `on:pointer-enter`, `on:pointer-leave` | `PointerEvent` | containers, buttons, inputs | the pointer crosses the element's box; moving between its children reports nothing | no |
| `on:focus`, `on:blur` | `FocusEvent` | buttons, inputs | the element takes or loses focus | no |
| `on:input` | `InputEvent` | inputs | after each edit the user makes | no |
| `on:change` | `InputEvent` | inputs | Enter or blur, if the user's edits changed the value | no |

Handlers accept `()`, `(cx)` or `(event, cx)`. On a component tag, `on:pointer-down`
is the `on_pointer_down` prop.

`on:secondary-click` is its own event: `on:click` never reports the secondary
button. `on:focus` and `on:blur` are compile errors on a container, `on:input`
and `on:change` anywhere but an `<input>`, and `on:click` on an `<input>`.

### Text input

```rust
<input aria-label="Name" value={name} placeholder="Your name" disabled={locked.get(cx)} />
```

`value` is a `Signal<String>`, required, and so is a name: a literal
`aria-label` or an `aria-labelledby`. State variants apply to the field, and
`focus:` shows however focus arrived. The field follows the application's writes and writes the user's edits back before
`on:input` runs. An application write is not an edit: it reports nothing. A
write made while the user has uncommitted edits, such as a filter applied in
`on:input`, leaves those edits to be committed. On blur, `on:change` runs before
`on:blur`.

The backend hook is `Backend::text_input`. Its default skips the element with one
warning per source site, and a backend with a field advertises
`Capability::TextInput`. `view!(gpui ...)` and `view!(zgx => ...)` reject
`<input>`: it belongs to the portable path.

The lowering translates each platform's events into these types. Backend-only
data stays in backend extension traits. A valid portable event that a backend
cannot deliver follows the skip-and-warn rule (`EventHandlers::names` lists what
was installed); events the platform can produce must not be silently dropped.

### Roles, names and states

| Markup | Meaning |
| --- | --- |
| `role="checkbox"` | `button`, `checkbox`, `switch`, `link`, `heading`, `list`, `listitem`, `article`, `group`, `textbox`, `tab`, `navigation`, `banner`, `contentinfo`, `main`, `complementary`, `alert`, or `role={Role::…}`. Buttons, headings, lists, list items, articles and landmark tags have the role of their tag. |
| `aria-label="…"`, `aria-label={…}` | The accessible name, fixed or computed. |
| `aria-labelledby="id"` | The text of the element with that `id`, typically `<label id="…">`. It wins over `aria-label`. |
| `aria-checked={…}`, `aria-expanded={…}`, `aria-selected={…}`, `disabled={…}` | A literal, or an expression the backend follows. |

`aria-labelledby` is resolved while the markup is compiled, against elements of
the same `view!` that have a literal `id` and literal text. A missing or
ambiguous `id` is a compile error. This keeps backends free of an id registry;
a name that has to be computed or cross components goes through `aria-label`.

An element with a control role (`button`, `checkbox`, `switch`, `link`, `tab`)
and a handler is one control: it takes focus, and Enter or Space activate it as
the platform does. A disabled element keeps its place and name, runs no click,
key or press handler and is skipped by Tab.

Neutrally these are `Semantics` on `ContainerSpec` and `ButtonSpec`, with each
value a `Bound<T>`: fixed, or a closure a backend calls in an effect.

### State variants

`hover:`, `active:`, `focus:`, `focus-visible:` and `disabled:` prefix any
portable utility, theme tokens included. `focus-ring` draws a ring in the
`focus` token around the element while the keyboard holds it, taking no room in
layout. They reach backends as `Style::variants`, apart from `Style::items`.

A disabled element takes no hover or active style. Which of two other states
wins when both set one property is up to the backend. A variant a backend cannot
paint is skipped with one warning per source site, like any other item.

GPUI tracks hover by pointer moves. A hover style that appears under a pointer
standing still, such as on a control enabled under it, is not cleared by a
single jump off the element; any move inside it first makes it consistent.

### Focus movement

Tab and Shift-Tab move between portable controls in document order without the
application binding anything. Space and Enter activate every control on every
backend: zgx leaves Enter alone on its own checkboxes and switches, so its
portable backend adds it.

- GPUI: keystrokes are observed after dispatch, in windows that draw portable
  views. An application keeps Tab by binding it to an action, or by calling
  `stop_propagation` or `prevent_default` in a GPUI key handler.
- zgx: its built-in traversal, which a native handler stops with
  `prevent_default`.

A portable `on:key-down` cannot cancel a key, so it sees Tab and focus still
moves.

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

`Color` is neutral rather than a GPUI `Rgba`, but its exact color space, alpha representation, font units, and text-measurement tolerance remain open questions. `Length`, `Radius`, `FontWeight`, `Duration`, and `Easing` are similarly neutral. Each backend has a conversion module (`Color -> gpui::Hsla/Rgba`, `Color -> zgx::scene::Color`) and text measurement conversion where needed once those representations are decided.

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
    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View;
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

    fn capabilities() -> Capabilities;

    fn supports(capability: Capability) -> bool {
        Self::capabilities().has(capability)
    }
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
11. unsupported style, class, element, event, and capability behavior: the item is skipped, inspection metadata records the omission, and exactly one warning is emitted per authored source site.

The suite runs headlessly wherever possible. GPUI uses `view-test-support`; zgx needs a headless scene harness rather than opening windows. Native smoke tests remain per-platform and are not substitutes for conformance.

## 7. Migration

Rake is in alpha, so migration is a direct cutover rather than a deprecation window:

1. Build the unified backend-generic lowering while the existing macros remain implementation inputs and test fixtures.
2. When the unified macro is ready, change `rake::view!` directly to emit backend-generic construction. Do not keep the GPUI-only lowering as a compatibility path.
3. Remove `rake_zgx::view!` in the same cutover. Do not keep a deprecated alias.
4. Migrate existing in-repo GPUI applications and examples in the same phase as the unified macro. The cutover is incomplete while in-repo callers still depend on the old lowering.
5. Provide a codemod for mechanical changes: add `B: Backend`, replace GPUI context types in portable components, convert children/slots to `Children<B>`, move `Signal::entity` uses to `gpui::SignalExt`, and split GPUI-only markup behind explicit escape hatches.

The portable markup subset is intended to be textually source-compatible: elements, attributes, class syntax, control flow, keyed loops, and component tags keep their current spelling. Code requiring GPUI handles, typed GPUI actions, direct `Entity` values, GPUI-only style closures, or three-argument event handlers is not portable and receives targeted diagnostics naming the escape hatch.

Examples migrate with applications. `examples/view` can continue to demonstrate GPUI-only capability through explicit escape hatches after migration, while a smaller portable example matrix compiles the same component for every backend.

## 8. Phased plan

Sizes are rough implementation sizes, including tests but not upstream zgx/GPUI changes.

| Phase | Size | Dependencies | Deliverable |
| --- | ---: | --- | --- |
| 0. RFC prototype | S | none | Preserved on branch `t3/portable-prototype`; direct-call generic trait prototype on GPUI/zgx. |
| 1. Neutral reactive core and macro-path proof | M | none | `rake-reactive` owner/signal/memo/effect/resource semantics with headless tests; GPUI adapter parity benchmarks; a narrow spike proving `view!`/`#[rake::component]` can emit and instantiate backend-generic calls on GPUI and zgx. |
| 2. Portable backend traits and primitives | M | phase 1 | `rake-view` type vocabulary, minimal static-dispatch GPUI/zgx adapters, keyed/conditional contract. |
| 3. Unified `view!` compiler and cutover | L | phases 1-2 | One macro parses existing syntax and emits backend-generic construction with spans/diagnostics. `rake::view!` switches directly, `rake_zgx::view!` is removed, and in-repo GPUI apps/examples migrate in this phase. |
| 4. zgx adapter parity | M | phases 1-3 | zgx retained-region lowering, signal/effect bridge, task cancellation, mount/disposal tests. |
| 5. Neutral theme | M | phase 2 | `rake-theme`, backend conversion, theme-token classes, invalidation semantics. |
| 6. `rake-ui` portable widgets | L | phases 3-5 | Buttons, text, containers, simple inputs/lists on portable primitives; GPUI-native widgets isolated. |
| 7. Conformance suite | M | phases 1-4 | Shared headless suite instantiated by GPUI and zgx in CI matrices. |
| 8. Migration tooling and documentation | M | phases 3-7 | Codemod hardening, portable example matrix, migration validation, documentation; no deprecation-window work. |
| 9. Third-backend readiness review | S | phases 1-8 | Implement a tiny throwaway/test backend outside the tree or in CI-only fixtures; fix contract leaks before accepting a real backend. |

Dependencies intentionally put reactivity before macro unification: the hardest semantic mismatch is not parsing but ownership/invalidation. Theme and widgets wait until there is a real neutral primitive surface.

## Prototype notes and lockfile constraint

The prototype is preserved on branch `t3/portable-prototype` rather than in this docs-only RFC branch. It uses static trait dispatch, the decided mechanism. `examples/portable-counter/src/lib.rs` contains the only application view implementation. The GPUI binary instantiates `GpuiBackend`; the zgx binary instantiates `ZgxPortableBackend`.

Important limitation: the prototype calls backend methods directly. It does not prove the production `view!`/`#[rake::component]` lowering path, so phase 1 includes a narrow spike that must prove macro-generated backend-generic construction on both GPUI and zgx before the full unified compiler is built.

No zgx crate, zgx-taffy, or zgx-specific wgpu dependency entered the main `Cargo.lock`: the zgx binary remains in the separate `crates/rake-zgx` workspace with its own lockfile because upstream zgx currently conflicts with the main dependency resolution. Keeping that nested workspace is accepted for now. Relaxing the upstream exact pins/forks is a later upstream ask, not a blocker.

This separation means the prototype cannot literally be launched from one Cargo workspace command with one feature flag. That is a lockfile/upstream constraint, not a consequence of the selected backend-selection model. The shared library compiles without either backend; the leaf crates choose their backend type explicitly.

## Open questions for the owner

1. What exact color space, alpha representation, font units, and text-measurement tolerance should portable theme/layout contracts use?
2. Should neutral signals be required to be `Copy` (generational runtime slots in every backend) or merely cheap `Clone` handles so zgx can wrap its native `Rc` signals directly?
3. Which existing GPUI caching behavior is semantic versus a backend optimization? In particular, should portable markup expose explicit cache hints or leave caching entirely to GPUI?
4. Are GPUI typed actions/keymaps part of the portable baseline, a capability, or permanently GPUI-specific?
5. Should browser/WebGPUI be treated as another backend in this same contract, or as a platform target of the GPUI backend as it is today?
6. Who owns zgx upstream changes needed for headless conformance, inspection, continuous host visibility, and reload quiescence?

## Phase 1 status (t3/reactive-core, draft)

Proven:

- `crates/rake-reactive`: renderer-neutral owner tree, `Copy` generational
  `Signal`/`Memo`/`Resource` handles, effects with `on_cleanup`, typed scoped
  context, owner-scoped `spawn_local` with cancel-on-drop tokens, batching,
  dependency replacement, and backend-shared `DependencyTracker`,
  `SubscriptionReconciler`, `ScopedContext`, and `OwnerResources` primitives.
  Headless tests cover the "Required semantics" bullets and the shared
  adapter primitives. The crate builds for `wasm32-unknown-unknown`; CI
  rejects GPUI/zgx in its graph via `scripts/check-core-dependencies.sh`.
- Macro spike: `#[rake::component]` accepts `<B: Backend>` components taking
  `cx: &mut Setup<B>`; a narrow lowering emits backend-generic construction
  for containers, static/signal-bound text, buttons with `on:click`, and
  keyed `for` loops. Generated shape: `<B as rake::portable::Backend>::container(&mut *cx, spec, vec![...])`
  with children bound to `let`s first (reborrow safety), reactive closures
  shadowing `cx` as the neutral `&mut Cx`.
- GPUI `experimental-reactive` now uses the neutral semantic primitives for
  dependency collection, subscription replacement, scoped context, and owner
  resource disposal. Entity-backed signal storage, observer entities, render
  subscriptions that notify the owning entity, GPUI foreground tasks, and
  cached-layout behavior intentionally remain GPUI-side: they are backend
  implementation mechanisms rather than portable semantics. `Signal::entity`
  moved out of the inherent signal API into the GPUI-only
  `rake::reactive::SignalExt` escape hatch (the closest existing public path
  to the GPUI backend leaf).
- GPUI parity bench command on both baseline `b28a421e` and the branch:
  `cargo bench -p rake-app --locked --features experimental-reactive,view-test-support --bench function_components -- --quick`
  (same Mac, 114 matching scenario rows). Quick-mode noise threshold used:
  ±25% on `p50_us`, because unchanged Plain/PlainCached/Raw control rows
  moved by as much as +23.0% on a single-instance microcase. Allocation and
  live-memory changes were treated as structural rather than noise. Results:
  Signals maximum `p50` delta +6.3% (`mount`, 100 instances: 593.209 →
  630.333 µs); Cached maximum +2.8%; memo chains were flat or faster
  (depth 1: 16.583 → 16.583 µs, depth 10: 19.834 → 19.792 µs, depth 50:
  37.0 → 36.5 µs); fanout 1000: 14104.875 → 13242.709 µs; signals 100×50:
  770.792 → 748.417 µs. Allocations/sample and live-after-mount bytes are
  unchanged in those rows (the mount allocation average differs by 0.143,
  one allocation in one quick sample, not a per-instance regression). The
  initial shared reconciliation implementation did regress allocations; the
  reconciler was tightened to one subscription map plus a fast path for
  unchanged dependency sets before these final numbers.
- zgx adapter: neutral signals copy out through zgx effect ordering and
  batching; keyed regions retain through zgx keys; owner disposal drops the
  neutral observers/subscriptions; zgx window task spawners are exposed to
  route mounts only when a real window is attached, preserving headless
  route-mount tests. Portable tests cover owner cancellation on the zgx
  runner, bound-text subscription disposal, and keyed-region disposal.
- One component source (`examples/portable-counter`) is the only
  application view implementation. Both leaf apps expose the same typed
  local-control actions (`counter.increment`, `counter.add-row`,
  `counter.reverse`, `counter.remove`, `counter.state`) under
  `RAKE_DEV_CONTROL=1`; the actions mutate the same shared signals as the
  buttons. Observed transcripts:

  | step | GPUI result | zgx result |
  | --- | --- | --- |
  | initial `counter.state` | `count=0; rows=[1, 2, 3]` | `count=0; rows=[1, 2, 3]` |
  | `counter.increment` | `count=1; rows=[1, 2, 3]` | `count=1; rows=[1, 2, 3]` |
  | `counter.add-row` | `count=1; rows=[1, 2, 3, 4]` | `count=1; rows=[1, 2, 3, 4]` |
  | `counter.reverse` | `count=1; rows=[4, 3, 2, 1]` | `count=1; rows=[4, 3, 2, 1]` |
  | `counter.remove` | `count=1; rows=[4, 3, 2]` | `count=1; rows=[4, 3, 2]` |

  A `counter.state` query after each mutation returned the same string on
  both backends.
- Local CI-equivalent verification on macOS passes for the gate scripts and
  formatting, portable workflow group, native macOS command list, function
  components command list, spacing/deep-lint commands, syntax snapshots,
  zgx nested workspace checks, and example lint corpus. Linux- and
  Windows-hosted jobs remain CI-only checks after push.

Decisions/deviations recorded:

- Open question 2 decided for Phase 1: signal handles stay `Copy`
  generational handles; the zgx adapter maps onto the neutral runtime store
  rather than exposing zgx `Rc` signals.
- `crates/rake-view` ships as package `rake-view-core` because
  `examples/view` already owns the `rake-view` package name in this
  workspace.
- Spike limitations: GPUI keyed rows are rebuilt per render in item order
  (zgx rows retain through zgx's keyed region); async-driven invalidation
  without an event does not yet re-render GPUI portable roots; the zgx
  runtime reaches constructors through a thread-local; the shared crate
  aliases `rake-view-core` as `rake` so `#[rake::component]` resolves its
  facade.
- The portable control commands prove shared observable state transitions.
  They are not a zgx element-inspection implementation; zgx inspection
  remains a later capability.

Remaining gaps after Phase 1:

- No independent conformance crate yet; the semantics tests, adapter tests,
  benchmarks, and two proof leaves are the current gate.
- The portable primitive vocabulary is still the narrow spike subset. Full
  elements, styles, events, capabilities, inspection metadata, and the
  unified compiler are Phase 2+.
- Browser/WebGPUI backend selection, zgx upstream headless conformance,
  continuous host visibility, and reload quiescence remain open.

## Phase 2 status (t3/portable-primitives, draft)

Implemented:

- `rake-view-core` now exposes a typed backend-neutral vocabulary for the
  initial portable subset: semantic containers and inline text elements,
  headings/paragraphs, lists/list items, buttons, keyed lists, and
  conditional/match regions. Element specs carry authored `SourceLocation`s.
- The RFC style subset is represented as typed `StyleProperty` values. Class
  utilities are still validated by the existing shared utility grammar in
  `rake-view-syntax`; the new `rake-view-values` crate holds the backend-neutral
  finite-length, fraction, opacity, and color value parsing shared by macro
  validation and portable interpretation. Unknown or malformed utilities remain
  compile errors in markup. Programmatically constructed unknown utility names
  are preserved as unsupported portable items rather than silently accepted.
- Named capabilities and static `B::supports(Capability)` queries are
  implemented. Text input and textarea are named capabilities rather than
  baseline constructors: GPUI text editing is entity/focus-manager based while
  zgx editing has a different composition/ime contract, so a honest common
  constructor needs more design rather than a least-common-denominator wrapper.
- Skip-and-warn is implemented in core. One warning is emitted per
  `(backend, item, authored file:line:column)` through `tracing::warn!`;
  repeated renders or reconciliations at that location are deduplicated. Core
  tests cover capability naming/querying, utility interpretation, and warning
  deduplication.
- The experimental portable macro lowering now emits the wider element/style
  vocabulary, source locations, container click/key events, and `if` regions
  through the existing `experimental-portable` path. General `match` lowering is
  still deferred to the Phase 3 unified compiler; `Backend::conditional` is the
  Phase 2 primitive for explicit selector-driven regions. The existing GPUI
  `view!` lowering and snapshots are unchanged.
- Both backends use static dispatch. GPUI interprets the portable style subset
  into GPUI style refinement and exposes inspection metadata from portable
  roots. zgx interprets the same typed subset into zgx styles and warns/skips
  items outside its current honest surface (notably overflow scrolling in the
  proof example).
- Keyed/conditional ownership is specified on `Backend`: identity is
  `(parent path, key or selector, component type)`, never position. GPUI now
  retains keyed row owners and conditional branch owners across reorder/equal
  selectors, disposes removed owners exactly once, and constructs fresh owners
  on reinsertion. zgx keeps zgx keyed-region retention and now also retains the
  corresponding neutral owners by key/selector. Unit tests for these semantics
  were added on both adapters.
- GPUI portable roots can be registered with the foreground-driven runtime
  handle. A signal flush scheduled outside an input event now notifies live
  portable roots after neutral effects flush, fixing the Phase 1 async-driven
  invalidation gap. The GPUI proof leaf registers its root.
- The shared counter source now exercises semantic containers, heading,
  article, list/list items, inline span/strong/em/br, sizing/spacing/color/
  border/radius/opacity/font utilities, a `B::supports(Capability::Inspection)`
  branch, keyed rows, and a deliberate `overflow-y-scroll` style. GPUI maps the
  scroll overflow; zgx skips it and emits the deduplicated warning.

Verification performed locally on macOS:

- `cargo fmt --all` in the root workspace and in the nested zgx workspace.
- `cargo test -p rake-view-core -p rake-reactive --lib`: 4 tests passed.
- `cargo clippy -p rake-view-core -p rake-view-syntax -p portable-counter --all-targets -- -D warnings`: passed.
- `bash scripts/check-core-dependencies.sh`: passed.
- `bash scripts/check-zgx-dependencies.sh`: passed.
- `cargo check -p rake-view-core --target wasm32-unknown-unknown`: passed.
- `cargo check -p portable-counter`: passed.
- `cargo check -p portable-counter-gpui` with `CARGO_PROFILE_DEV_DEBUG=0`: passed.
- `cargo check -p portable-counter-zgx` in the nested zgx workspace: passed.

Follow-up verification on macOS after freeing disk space (debug info off):

- `cargo test -p rake-gpui --features experimental-portable --lib portable`:
  both GPUI keyed-row and conditional-branch ownership tests pass.
- `cargo test --manifest-path crates/rake-zgx/Cargo.toml -p rake-zgx-macros -p rake-zgx --locked`:
  passes, including all five zgx portable tests (owner cancellation, bound-text
  subscription disposal, keyed-row and conditional-branch owner retention, keyed
  region subscription disposal).
- `cargo test -p rake-view-core -p rake-reactive`: 25 tests pass.
- clippy `-D warnings --all-targets` for the zgx nested workspace (the CI
  command) and for `rake-gpui` with `experimental-portable` plus
  `portable-counter-gpui`: pass after fixing unnecessary `&mut` arguments in
  the new tests and factoring a complex closure type.
- The zgx host did not install Rake diagnostics, so the skip-and-warn warning
  was emitted into no subscriber and was invisible. `rake_zgx::App::run_with_control`
  now installs `DiagnosticsConfig` like the GPUI host does.
- Both proof leaves were launched with `RAKE_DEV_CONTROL=1` and driven with the
  same `rake ctl commands run <id> --args null` sequence:

  | step | GPUI result | zgx result |
  | --- | --- | --- |
  | initial `counter.state` | `count=0; rows=[1, 2, 3]` | `count=0; rows=[1, 2, 3]` |
  | `counter.increment` | `count=1; rows=[1, 2, 3]` | `count=1; rows=[1, 2, 3]` |
  | `counter.add-row` | `count=1; rows=[1, 2, 3, 4]` | `count=1; rows=[1, 2, 3, 4]` |
  | `counter.reverse` | `count=1; rows=[4, 3, 2, 1]` | `count=1; rows=[4, 3, 2, 1]` |
  | `counter.remove` | `count=1; rows=[4, 3, 2]` | `count=1; rows=[4, 3, 2]` |

  Over the whole run, including two extra mutations, the zgx leaf logged
  exactly one warning and GPUI logged none:

  ```text
  WARN rake_view_core::portable {"backend": "zgx", "item": "overflow-y-scroll", "location": "examples/portable-counter/src/lib.rs:159:27", "message": "portable item unsupported by backend; item skipped"}
  ```

Still not verified locally:

- Workspace-wide tests and the full spacing/deep-lint matrix; CI is the gate.
- `function_components` benchmark: not rerun because the production GPUI
  `view!` lowering and reactive path were not changed.
- The GPUI async-invalidation fix (roots notified after a flush outside an
  input event) has no dedicated test yet.
- CI does not build `rake-gpui` with `experimental-portable`, so the GPUI
  portable tests above run only locally.

Remaining Phase 2 gaps:

- zgx inspection metadata is not yet exposed (`Capability::Inspection` is GPUI-only).
- General `match` markup lowering, text inputs/textareas, neutral themes,
  widgets, and the separate conformance crate remain explicitly later phases.

## Phase 3 status (t3/unified-view-compiler, draft)

Implemented:

- `rake::view!` now has explicit backend-selection syntax in the macro input:
  `gpui cx =>` selects concrete GPUI construction, `portable cx =>` lowers
  through the `B: Backend` type parameter in scope, and `zgx =>` selects
  concrete zgx construction. Unqualified invocations currently retain the
  concrete GPUI meaning. `#[rake::component]` rewrites concrete GPUI component
  markup with the explicit GPUI selector, while backend-generic components use
  the portable selector and their `B` parameter.
- The zgx macro crate is removed. zgx lowering lives in
  `rake-view-syntax` beside the other lowering code; callers use
  `rake::view!(zgx => ...)`; `rake_zgx::view!` and `rake-zgx-macros` have no
  in-repo call sites or CI package references. The main `Cargo.lock` still has
  no zgx dependency entries.
- Portable `match` lowering, typed zgx conditional/keyed construction, and the
  `<native>{expression}</native>` escape hatch are implemented. The escape
  hatch stores a construction closure because `gpui::AnyElement` is not
  `Clone`; the backend trait shape is
  `embed_native(impl Fn() -> NativeView + 'static)`.
- Portability diagnostics name the targeted escape hatch for typed GPUI
  actions, retained entities, GPUI style closures, unsupported event shapes,
  and non-portable attributes. trybuild coverage includes action, entity,
  handler, and style diagnostics.
- `scripts/migrate-view-phase3.py` mechanically rewrites the temporary
  `native_view!` name back to `view!` and old `rake_zgx::view!` invocations to
  the explicit zgx selector, and prints manual-review items for semantic
  migration work. On the final tree it rewrote zero remaining call sites (the
  mechanical migration had already been applied) and printed 32 manual-review
  items, dominated by three-argument GPUI handlers, retained entity access,
  and component-children migration.

Verification performed locally on this Mac:

- `cargo fmt --all --check` in the root workspace: passed.
- `cargo fmt --manifest-path crates/rake-zgx/Cargo.toml --all --check`: passed.
- `cargo run -p rake-app-cli --locked --bin rake -- format --check`: passed
  after preserving explicit zgx selectors in formatter reparse checks and
  formatting the new native-escape test.
- `./target/debug/rake lint`: 873 Rust files checked, 0 diagnostics.
- `bash scripts/check-core-dependencies.sh` and
  `bash scripts/check-zgx-dependencies.sh`: passed.
- `cargo test -p rake-app --test view_ui --locked`: passed, including the four
  new portability escape diagnostics.
- `cargo test -p rake-app-cli --locked --bin rake format::tests::every_repository_view_is_token_equivalent_and_idempotent`:
  passed.
- `python3 scripts/test-deep-lints.py` and `python3 scripts/check-deep-lints.py`:
  passed, with zero unexpected/deep diagnostics.
- `cargo clippy -p rake-gpui -p portable-counter-gpui --all-targets --locked -- -D warnings`
  and `cargo test -p rake-gpui -p portable-counter-gpui --locked`: passed.
- Nested zgx `cargo build`, `cargo clippy --all-targets --locked -- -D warnings`,
  and `cargo test -p rake-zgx --locked`: passed.
- Workspace `cargo clippy --workspace --all-targets --locked -- -D warnings` and
  `cargo test --workspace --locked --no-fail-fast`: passed.

Performance gate:

- Benchmark command on both main (`10d296b9`) and this branch:
  `cargo bench -p rake-app --locked --features experimental-reactive,view-test-support --bench function_components -- --quick`.
  After compilation, each benchmark binary was run twice alternately on the
  same otherwise idle Mac; 104 matching scenario rows were compared using the
  mean of the two runs.
- Noise measurement: the repeat-to-repeat `p50_us` spread had mean 3.65% on
  main and 3.64% on the branch; the largest single repeat spread was 25.6% on
  main and 14.4% on the branch, both in small quick-mode control rows. The
  noise threshold therefore remains ±25%, matching Phases 1-2.
- Result: maximum mean regression +7.9% (`Cached/reorder`, 100 instances,
  460.812 → 497.041 µs), within noise. Signals maximum +7.1%
  (`children`, one instance, 22.834 → 24.459 µs); Plain maximum +3.1%;
  PlainCached maximum +1.6%; Raw maximum +5.4%; Cached mean -0.2%, Plain mean
  -1.7%, PlainCached mean -1.0%, Raw mean -0.4%, Signals mean -0.4%.
  Allocations/sample and live-after-mount bytes were identical in all 104
  rows.
- `examples/view` compile time was measured by `cargo clean -p rake-view`
  followed by `cargo build -p rake-view --locked`, twice per branch with
  dependencies already built. Main: 9.24 s and 5.60 s (mean 7.42 s). Branch:
  5.43 s and 4.62 s (mean 5.03 s). The first cold measurement is noisy, but
  there is no compile-time regression. Binary size: main 31,653,256 bytes;
  branch 31,710,936 bytes (+57,680 bytes, +0.18%).

Behavior parity:

- `examples/view` was built with devtools on main and on the branch and both
  copies were launched with `RAKE_DEV_CONTROL=1`. The initial `inspect tree`
  JSON documents were exactly equal (66 elements, 0 omitted); `snapshot` was
  exactly equal after scrubbing only the runtime UUID; `routes list`,
  `tabs list`, and `commands list` were exactly equal.
- `examples/notes` was built with devtools on main and on the branch. Each
  copy was run sequentially with `RAKE_DEV_CONTROL=1` and a private temporary
  `RAKE_NOTES_DATA_DIR`. `notes.list` returned the same three welcome notes;
  `notes.create` with `{"title":"Parity probe","body":"alpha beta"}` returned
  the same `id=4`, `version=1`, `words=2` summary; the following `notes.list`
  returned the same four-note result. Initial and final inspection trees both
  had the same element counts (100 initial, 108 final) and were structurally
  equal after ignoring runtime capture IDs, boundary numbering, and window
  focus/visibility state. The remaining differences were runtime-generated
  IDs and whether macOS had activated the sequentially launched window, not
  markup behavior.
- The portable counter was rerun on both backends with the Phase 1/2 command
  sequence. Both backends returned the same committed states:

  | step | GPUI result | zgx result |
  | --- | --- | --- |
  | initial `counter.state` | `count=0; rows=[1, 2, 3]` | `count=0; rows=[1, 2, 3]` |
  | `counter.increment` | `count=1; rows=[1, 2, 3]` | `count=1; rows=[1, 2, 3]` |
  | `counter.add-row` | `count=1; rows=[1, 2, 3, 4]` | `count=1; rows=[1, 2, 3, 4]` |
  | `counter.reverse` | `count=1; rows=[4, 3, 2, 1]` | `count=1; rows=[4, 3, 2, 1]` |
  | `counter.remove` | `count=1; rows=[4, 3, 2]` | `count=1; rows=[4, 3, 2]` |

  The zgx run emitted the expected deduplicated warning:

  ```text
  WARN rake_view_core::portable {"backend": "zgx", "item": "overflow-y-scroll", "location": "examples/portable-counter/src/lib.rs:159:27", "message": "portable item unsupported by backend; item skipped"}
  ```

Decision/deviation recorded — Phase 3 is **not complete**:

- Decision 4 is not yet satisfied. Although the temporary `native_view!`
  compatibility macro is gone, unqualified and explicit-GPUI `view!`
  invocations still expand through the pre-existing concrete GPUI code
  generator. The portable constructor lowering is an additional selectable
  path, not the single lowering required by the RFC.
- The current GPUI portable backend also retains a `PortableView` tree before
  interpreting it into GPUI elements. That was acceptable as a Phase 1/2
  spike, but it does not satisfy the Phase 3 zero-cost/no-shadow-tree target
  for production GPUI lowering.
- In-repo applications were therefore not migrated to backend-generic
  portable components. This is a deliberate stop rather than a hidden
  whole-tree escape: real applications use dense GPUI-only surfaces. For
  example `examples/notes/src/view.rs` combines GPUI style closures,
  `key-context`, focus handles, entity-backed editors, and three-argument
  event handlers in one tree; wrapping enough of that tree in `<native>` to
  compile it portably would be the forbidden whole-tree compatibility path
  under another spelling.
- The correct next implementation step is to make the unified compiler lower
  the portable subset directly to backend trait construction while handling
  concrete-GPUI-only attributes through narrow backend extension hooks or
  explicit per-node native embeds, then migrate applications incrementally
  from leaves inward. Until that exists, the large application migration is
  blocked by compiler capability rather than by call-site count.

Final call-site counts in Rust sources on this branch:

- `native_view!`: 0
- `rake_zgx::view!`: 0
- `view!` total: 417 in the root workspace plus 13 in the nested zgx workspace (430 lexical invocations across all Rust sources)
- explicit `view!(portable ...)`: 6
- explicit `view!(zgx ...)`: 13
- explicit `view!(gpui ...)`: 0

Remaining gaps after Phase 3:

- Exactly one production lowering and direct zero-cost GPUI instantiation.
- Migration of in-repo GPUI applications to backend-generic components.
- Explicit GPUI selector use at concrete call sites; unqualified invocations
  still mean GPUI.

## Phase 4 status (t3/zgx-parity, draft)

Implemented:

- `docs/backends/zgx-parity.md`: the feature-parity audit comparing
  `expand_zgx`, `ZgxBackend` (portable path) and `GpuiDirectBackend`
  across elements, text, bound text, keyed lists, conditionals, events,
  styles, theme tokens, native embeds, components and focus, marking what
  blocks the step-9 fold of `expand_zgx` into the shared emitter.
- Retained-region lowering on neutral owners: `ZgxBackend::root` wraps the
  portable tree in `compose::component` whose mount context retains an
  `OwnerGuard` for a dedicated child owner, `keyed` retains one guard per
  row through `compose::keyed`'s `Context`, and `conditional` now uses
  `compose::switch` (the same primitive `expand_zgx` uses) with the old
  branch owner disposed before the replacement builds. `Ui::remove`
  dropping retained resources disposes the whole neutral subtree — effects,
  signals, spawned tasks and cleanups — exactly once, so unmounting a route
  or region no longer leaks reactive state.
- Container and button events: `on:click`, `on:key-down` and `on:key-up`
  bridge to zgx node listeners (`on_click_with`/`on_event`) and deliver
  neutral `ClickEvent`/`KeyEvent` values — modifiers, tracked pointer
  position, semantic key mapping — followed by a runtime flush. Other
  event names remain outside the portable vocabulary.
- Style parity: flex direction (all five variants), wrap, grow/shrink,
  `flex_basis` including auto/percent, `AlignItems`/`AlignSelf`/`Justify`,
  percent and `auto` margins and padding, percent min/max sizes,
  non-uniform `border_edges`, and sized `Width`/`Height`/`Min`/`Max`
  dimensions. Semantic kinds now map `id`, `aria-label`, `role`
  (article/list/list-item) and `heading`, and inline kinds get the same
  row-default direction as `GpuiDirectBackend::base_direction`.
- Theme mode following: `rake_zgx::portable::theme::install(cx, zgx,
  ModePreference)` mirrors `rake_gpui::portable::theme::install` — it
  installs the neutral theme signal, follows the zgx runtime's reported
  system appearance through `Themes::follow_system`, and re-resolves on
  `Selection::set_mode`. This replaces the phase-5 `Theme::dark()` pin;
  `examples/portable-counter-zgx` now mounts through
  `rake_zgx::portable::mount` and installs `ModePreference::System`.
- Headless tests: keyed reorder keeps row reactive state and disposes
  removed rows; conditional switch disposes the replaced branch; a task
  spawned on a mounted owner cancels on unmount; repeated mount/unmount
  returns zgx effect counts to baseline and drops neutral signal state;
  theme-token classes still bridge theme replacement.

Remaining gaps:

- The step-9 blocker that is not backend work: `expand_zgx` expressions
  read **zgx** signals inside zgx-tracked closures, while the portable
  path reads **neutral** signals inside neutral effects that copy out to
  zgx signals. A `view!(zgx => ...)` tree lowered through `ZgxBackend`
  would freeze bound text at its first value. Step 9 must migrate zgx call
  sites to neutral signals or add a zgx-to-neutral read bridge (see
  `docs/backends/zgx-parity.md`).
- `expand_zgx`-only surface (`on:event` raw streams, extra aria
  attributes, `style` closures) stays rejected by the portable vocabulary at
  compile time — a vocabulary decision, not an adapter gap. Pointer, focus,
  blur and text events joined the vocabulary later (see portable input and
  events).
- Scroll regions warn once (`Capability::Scroll` not advertised); shadows,
  selected-text color, percent font sizes/gaps/radii and mixed-unit border
  widths warn once; click position is the last tracked pointer position
  and the `on:click` button is always `Primary`.
- `Capability::Inspection` remains unadvertised; zgx has no inspector
  protocol.


## Phase 5 status (t3/neutral-theme, draft)

Implemented:

- `crates/rake-theme`: a GPUI-free, zgx-free crate holding the neutral token
  set from section 4 — `ColorTokens` (the RFC roles plus a `line` hairline
  border color), `RadiusTokens` (`control`, `card`), `TypographyTokens`
  (`body`, `caption`, `heading` as size/line-height/weight `TypeStyle`s),
  `SpacingTokens`, and `MotionTokens` — with `Theme::light()`/`dark()`
  presets, `for_mode`/`for_preference` resolution, and role lookup methods.
  `rake_theme::install` stores the theme as a `Signal<Theme>` in scoped
  context; `current`/`resolve` read it, with `Theme::default()` (light) as
  the uninstalled fallback.
- Theme-token classes in the portable `view!` path: `bg-<role>`,
  `text-<role>`, `border-<role>`, `rounded-control|card`, and
  `text-body|caption|heading` lower to symbolic `StyleProperty::Themed*`
  items in `rake-view-core`. Unknown tokens remain `Unsupported` and are
  skipped with the existing warn-once diagnostic, never a compile error.
- GPUI adapter (`rake-gpui::portable::theme` + `apply_style`): resolves
  tokens at render time into GPUI colors/lengths/`FontWeight`;
  `theme::install(cx, window, runtime, ModePreference)` tracks window
  appearance so `System` follows OS light/dark, and `theme::set_mode`
  switches preferences at runtime.
- zgx adapter (`rake-zgx` portable backend): bridges the neutral theme
  signal into a zgx signal via a copy-out effect and applies tokens through
  `View::reactive_style`; unsupported-token warnings are unchanged.
- `examples/portable-counter` now uses only theme tokens and runs on both
  backends; the GPUI leaf installs `ModePreference::System` and the zgx leaf
  installs the dark preset.
- `docs/theme.md` documents tokens, installation, class names, and
  invalidation semantics.

Invalidation semantics (see `docs/theme.md` for the full contract): replacing
the theme signal marks the install keep-alive observer dirty, scheduling a
backend flush. GPUI then re-renders every tracked portable root (whole-root
invalidation); zgx rewrites the bridged signal so only `reactive_style`
closures re-evaluate. `set_if_changed` suppresses equal replacements.

Tests: `rake-theme` unit tests cover presets, role resolution, and signal
invalidation; `rake-gpui` gains a `#[gpui::test]` proving a theme replacement
re-renders a registered portable root; `rake-zgx` gains a test proving the
bridged zgx signal follows the neutral theme.

Remaining gaps:

- zgx system-appearance tracking is not wired (no mount-time appearance
  hook); the zgx leaf pins `Theme::dark()`.
- Theme tokens currently reach only the portable `view!` path; concrete GPUI
  `view!` lowering is unchanged (Phase 3 is still incomplete).
- GPUI invalidation is whole-root per flush, not per-element.

## Phase 6 status (t3/portable-widgets)

First slice of portable widgets, in `crates/rake-ui-core` (unpublished). GPUI
keeps its full-featured `view!` emitter and `rake_ui` keeps its GPUI widgets
unchanged; portable markup covers the shared subset.

### Crate layout

The behaviour and the portable widgets live together in `rake-ui-core`, which
depends on `rake-view-core` and `rake-theme` only. A module inside `rake-ui` was
the other choice. It does not work yet: `rake-ui` depends on GPUI
unconditionally, so a zgx application would link GPUI, and `rake-ui` is
published while `rake-view-core` is not. Once the portable crates are published,
`rake-ui` can re-export this crate as a `portable` module. `rake-ui-gpui` was
not split out: nothing moved, so `rake-ui` is still the GPUI crate.

`behavior` holds the renderer-free state rules (`press`, `toggle`, `Flag`),
`tokens` the utility strings, and each widget module its options and accessibility
contract. A widget is a function generic in `B: Backend`, plus a component tag
where one can be expressed.

### Widgets

The same generic cases (`cases::widgets` in `rake-view-conformance`) run on all
three backends.

| Widget | GPUI direct | zgx | record backend |
| --- | --- | --- | --- |
| `Button` (primary, secondary, ghost, danger; disabled; icon-only) | works | works | works |
| `Text` (body, label, caption, heading; tones; bound) | works | works | works |
| `Stack` (row, column, gap, padding, page and card surfaces) | works | works | works |
| `Divider` (horizontal, vertical) | works | works | works |
| `Checkbox` | works | works | works |
| `list` (keyed rows) | works | works; see item data below | works |
| `TextInput` (label, placeholder, disabled, `on_input`, `on_change`) | works | works | works |

GPUI builds no accessibility tree headlessly, so its harness reads the role,
name and states each element was given. A text field's node is made by the
field itself, so there the harness reads what the field was given.

`examples/portable-widgets` is shared by `portable-widgets-gpui` and
`portable-widgets-zgx`.

### Accessibility contract

- A control has the role of what it is: a button, or a checkbox that is one
  element holding its box and label.
- An icon-only button must be given a name; `ButtonOptions::icon` requires one.
- `checked` and `disabled` are states, not words in the name.
- A disabled control keeps its place and name, never calls its handler, is
  skipped by Tab and paints muted tokens.
- Hover, press, keyboard focus and disabled paint are theme-token variants.

### Missing from the portable vocabulary

| Gap | Effect on widgets |
| --- | --- |
| No textarea, selection or caret API, password or input types. | Editors stay backend-specific. |
| No focus handles, autofocus or arrow movement between items. | No radio group, menu or list navigation. |
| No `<a href>`: a link is `role="link"` with a handler. | Links have no destination a backend can show. |
| No `<label for>`, and `aria-labelledby` takes literal ids of the same `view!`. | A component cannot be named by a label outside it. |
| No transparent background. | Ghost buttons paint `surface`. |
| No spacing-token utilities. | A custom `SpacingTokens` scale does not move widgets. |
| `h-px`, bare `border-t` and `self-stretch` are not interpreted. | Dividers are sized boxes, and a column takes only its content width unless told otherwise. |
| Themed text overrides `font-weight` on zgx, and the theme has no medium weight. | Buttons cannot be bolder than body text. |
| No image or icon element. | Icon buttons draw a glyph. |

Limits of `view!` and `#[component]` that shaped the API:

- A built `B::View` cannot be spliced into markup, so widgets that take views
  are functions and only components accept `{children}`.
- `class` must be a literal. A button took static text only; it now takes
  computed labels and markup.
- A component tag needs its generated `Props` type in scope and every field
  set. Boxed event props cannot be `Clone`, and `list` is generic in more than
  the backend, so it has no tag.

Known limits of this slice:

- Keyed rows sit in the list's own column; the parent's gap and direction do not
  reach them.
- zgx keeps the first item value of a retained row until the backend `keyed`
  contract compares items. `list` already requires `T: PartialEq`.
- The example windows were launched under Xvfb, where both processes stayed up
  but every capture was black, so their rendering has not been checked by eye.

## Phase 7 status (t3/portable-conformance)

Implemented:

- `crates/rake-view-conformance` (unpublished, renderer-neutral): the
  `Harness` trait (this RFC's `ConformanceBackend`), the cases written once
  against the portable vocabulary, and `conformance_suite!`, which emits one
  test per case so a backend cannot drop one.
- Two instantiations: `crates/rake-gpui/tests/conformance.rs`
  (`GpuiDirectBackend` on GPUI's test platform) and
  `crates/rake-zgx/tests/conformance.rs` (`ZgxBackend` on a windowless `Ui`,
  scheduled by the real `ZgxHooks` over a locally ticked executor).
- Cases mirror no backend state. They read painted text and boxes (and, on
  zgx, the accessibility tree) and deliver pointer and key events at painted
  positions.
- Each backend lists its known gaps. A gap is still run and must fail with
  its documented symptom; a gap that stops failing fails the suite.

| RFC area | Covered | GPUI gaps | zgx gaps |
| --- | --- | --- | --- |
| 1. Static primitives, names | text, roles, names, states, `aria-labelledby`, native embed | none | none |
| 2. Reactivity | bound text, equal-memo suppression, effect order, branch dependencies, batching, cleanup, root unmount | root unmount | none |
| 3. Resources | resolve, cancel and reject stale, retry, latest value, cancel on disposal | none | none |
| 4. Keyed | order, state, disposal, per-row events, item data, layout, duplicate keys | layout | layout, item data |
| 5. Conditional/match | ownership, state, guards, layout participation | none | none |
| 6. Style/layout | spacing, sizing, flex, color, border, radius, theme replacement | none | none |
| 7. Events | click data, first click after mount, secondary click, pointer down/up/enter/leave, focus, blur, text input, key bubbling, keyboard activation, Tab and Shift-Tab, disabled controls, hover, active and focus-visible styles | none | none |
| 8. Context | components, keyed rows, branches, markup children | markup children | markup children |
| 9. `RouteMount`/`WindowHost` | not covered: portable views have no route or window contract yet | | |
| 10. Checkpoint/reload | not covered: no backend claims it for portable views | | |
| 11. Unsupported behavior | one warning per source site, content kept, capability queries, inspection record | inspection record | inspection record |

Context interruption at native boundaries is not tested.

Fixed while adding the suite:

- zgx: fraction lengths (`w-1/2`, `w-[50%]`) reached zgx's 0 to 100 percent
  setters as 0 to 1, in both `ZgxBackend` and the concrete zgx `view!`.
- zgx: a button's `id` replaced its visible label as the accessible name.
- zgx: default hover and press styles repainted an authored button
  background.
- GPUI: portable buttons could not take focus, so keyboard users could not
  activate them and key handlers around them never ran.
- GPUI: `theme::set_mode` and theme signal writes did not repaint direct
  roots.
- GPUI: element ids changed after a node's first draw, so the first click on a
  button in a freshly built component or branch could be dropped.
- `view!`: component tags and zero-argument handlers emitted unused-`cx`
  warnings.

Open gaps:

- Both: keyed rows sit in a column container of their own, so a parent's
  `flex-row` or `gap` does not reach them.
- Both: `{children}` markup is built under the caller's owner, so a compound
  component cannot provide context to it.
- Both: skipped items are not recorded for inspection. (Secondary click was
  also missing until portable input and events.)
- GPUI: the test platform never builds an accessibility tree, so the suite
  reads the role, name and states each element was given, not a platform tree.
- GPUI: dropping a `DirectRoot` does not dispose the owner it was given; its
  effects and tasks live until the caller disposes it.
- zgx: a retained keyed row keeps the item value it was first built from
  (fixed in step 9, see below).

## Phase 9 status (t3/test-backend)

Third-backend readiness check. `tests/record-backend` (unpublished) is a
backend whose view is a plain in-memory tree, written against the public APIs of
`rake-view-core`, `rake-reactive` and `rake-theme` only, as an out-of-tree
author would write one. It lays the tree out with `taffy`, records what a window
would paint, delivers pointer and key events and schedules on a pumped
executor. CI runs it in the `portable` job.

Results:

- Conformance suite: 79 cases, 78 pass. One known gap,
  `context_reaches_children_passed_as_markup`, which every backend has.
- `examples/portable-counter` (the component, the leaf component and the view
  helper) mounts and responds unchanged. Its only skipped utility is
  `overflow-y-scroll`.
- The GPUI and zgx gaps in keyed layout, secondary click and inspection records
  did not recur, so they are limits of those backends, not of the contract. The
  zgx item-data gap is different; see below.

Leaks found and fixed:

| Leak | Fix |
| --- | --- |
| A crate depending on both `rake-core` and `rake-view-core` could not expand portable `view!` or `#[component]`: `rake-core` shadowed the portable facade. | The portable facade lookup prefers `rake-view-core`. |
| A runtime owns its `BackendHooks`, and hooks had only a strong `Runtime` to flush with, so every backend built a reference cycle. | `Runtime::downgrade` and `WeakRuntime`. |
| Building inside an effect, as a retained backend must, subscribed the effect to every value read while building. | `Cx::untracked`, documented on `Backend`. |
| `on_cleanup` on a child owner inside an effect attached to the effect, so component cleanups ran at the wrong time. | Effect cleanup scopes now match their owner. |
| An effect created inside an effect of the same owner handed its cleanups to the outer one. | It registers on its owner directly. |
| `Cx::scope_child` returned a dead owner after that scope was disposed directly. | A fresh owner is created. |
| Each backend copied the name of a skipped style item. | `StyleItem::name`. |
| The default flow direction of an element was private to GPUI and copied by zgx. | `ContainerSpec::base_direction`. |
| `portable::mount` returns no owner, so nothing but dropping the runtime unmounts. | `mount_owned`. |
| The portable example's text named GPUI and zgx. | Neutral wording. |
| What `button` must do for focus and keyboard activation was written only in the conformance cases. | Documented on `Backend::button`. |

Leaks remaining (both closed by step 9, see below):

- `keyed` items have no `PartialEq`, so a backend that keeps rows cannot tell
  which changed. It either rebuilds every row when the list changes, losing
  focus and native state (the record backend does this), or keeps stale item
  data (zgx). Passing `row` a per-item signal, or bounding `T: PartialEq`, fixes
  it and changes the trait.
- Keeping a region's owner and state across rebuilds has no helper. The record
  backend builds it from `scope_child`, `provide` and `owner_context`;
  rake-gpui has a private node registry. Owner-disposing guards are likewise
  written again in each retained backend.
- `{children}` markup is built under the caller's owner.
- `embed_native` receives no `cx`, so a native view cannot read signals or tie
  its lifetime to an owner.
- `Capability::Inspection` can be declared, but the trait has no way to return
  what was inspected. Skipped items are read through backend-specific APIs.
- `view!` selectors name `gpui`, `zgx` and `portable`, and the macros resolve a
  fixed list of facade crates. A third backend crate cannot re-export the macros
  under its own name; applications depend on `rake-view-core` directly.
- The suite reads painted geometry, so even a test backend needs a layout
  engine.

### Runtime ownership (fixed)

The GPUI and zgx hooks held their runtime strongly, so a runtime and all it
retained were never freed. Both now hold a `WeakRuntime`, and a flush that
finds its runtime gone does nothing. The rule is: **whatever renders a runtime
owns it; nothing the runtime itself retains does.**

| Owner of the runtime | Held for |
| --- | --- |
| Any `Runtime`, `Cx` or `Subscription` an application keeps | As long as it keeps it. |
| `DirectRoot` and `PortableRoot` entities | Until GPUI releases them. |
| `rake::portable::gpui::setup` registry | The application. |
| GPUI `theme::install` | Until another install replaces it. |
| zgx root, event handler, bound text, themed and keyed nodes | Until zgx removes the node. |

A GPUI tree's `GpuiAmbient` follows the same rule: its host owns it, and the
node registry, retained entities and effects hold it weakly. A caller of
`portable::mount` with the GPUI direct backend must keep the ambient it passes
for as long as the view is drawn.

Hooks were not the only cycle. `effect`, `memo` and `resource` captured a `Cx`
in callbacks the runtime stores, GPUI keyed lists and conditionals owned their
own entities, and the zgx keyed list and theme bridge held contexts. All now
follow the rule.

Dropping the last handle frees signals and cancels tasks without running the
cleanups of owners that were never disposed; a `DirectRoot` still does not
dispose its owner on release. An application closure or future that captures a
`Cx` and is stored in the same runtime keeps it alive until it is dropped.

Not exercised: text measurement and drawing, IME composition, a platform
accessibility tree, a native widget system behind `embed_native`,
`RouteMount`/`WindowHost`, and checkpoint/reload. (Text input and pointer events
joined the vocabulary later.)

Recommendation: the contract is ready for a third backend to be written on
public APIs, as an experiment pinned to this repository. It is not ready to be
promised as stable. Decide the `keyed` item shape first, since it is a
signature change that every backend has to follow, and add the region retention
helper before a second retained backend outside this repository copies it.

## Step 9 status (t3/step9-cleanup)

Decisions 5 and 6 above settle what step 9 deletes and how keyed lists treat
item data.

Deleted: `PortableView`, `PortableRoot`, the Backend v1 `GpuiBackend` with its
runtime adapters and event helpers, and the `native_view!` codemod. The GPUI,
zgx and portable emitters stay separate and share the context identifier, the
`<native>` child rule, the `for`-row checks and the hook source locations.

Keyed lists: `Backend::keyed` items implement `KeyedItem`
(`Clone + PartialEq + 'static`), and `view!` reports a missing implementation
on the loop. A row with an equal item keeps its owner and what was built for
it. A changed item rebuilds or updates the row under the same owner:

- GPUI keeps its reactive node entities and re-runs their effects.
- zgx mounts a new row node and disposes the replaced one; owners of the row,
  and of the components, lists and branches inside it, carry over.
- The record backend builds the row again under its retained owner.

This closes the two keyed leaks phase 9 listed. `Setup::region` (hidden) is the
retention helper a retained or eager backend uses. The zgx item-data gap is
gone from its conformance list, and `changed_rows_update_and_keep_their_state`
covers component props, conditionals and nested lists on every backend.

The concrete `view!(zgx => …)` loop follows the same rule: items are
`KeyedItem`, an equal row keeps its node, and a changed item replaces the row
node. It has no neutral owners, so state local to the replaced node (component
signals, focus) is not carried over.

## Portable input and events status (t3/portable-input)

Added pointer down/up/enter/leave, secondary click, focus, blur, `on:input`,
`on:change` and a single-line `<input>` on GPUI direct, zgx and the record
backend, plus the `TextInput` widget in `rake-ui-core`. This unblocks text input
from phase 6. Section 3 describes the vocabulary. The same conformance cases run
on all three backends.

| Feature | GPUI direct | zgx | record backend |
| --- | --- | --- | --- |
| click, secondary click, key down/up | works | works | works |
| pointer down/up | works | works | works |
| pointer enter/leave | works | works; position is limited | works |
| focus, blur | works | works | works |
| `<input>`, input, change | works (GPUI Base field) | works (zgx editor) | works (test double) |
| accessible name of the input | works; observed as what the field is given | works | works |

Signature changes for backends: `Backend::button` takes `EventHandlers` instead
of a click closure, and `Backend::text_input` is a new provided method.

Known gaps:

- IME composition is not tested on any backend, and no composition events are
  reported.
- No selection or caret API, no multiline, no password or other input types.
  Line breaks in a written value are not shown.
- GPUI runs `on:click` before `on:pointer-up`; zgx and the record backend run
  it after.
- zgx enter and leave events carry no position of their own: they report the
  last position the element saw, which is the origin before it saw any.
- GPUI: keys that the field binds, such as Backspace and the arrows, do not
  reach `on:key-down`.
- The keyboard context-menu key does not run `on:secondary-click`.
- Blur may not be reported when the focused element is removed.
- Deactivating the window blurs on GPUI and zgx, which also commits the field.
- A press on something that cannot take focus keeps focus on GPUI; the record
  backend blurs.
- GPUI keeps one hover listener per element, so `gpui:on-hover` with
  `on:pointer-enter` or `on:pointer-leave` on one element is a compile error.
- `TextInput` with a reactive `disabled` rebuilds the field when the flag flips,
  like the other controls.
- The example windows have not been checked by eye: captures under Xvfb were
  black.

## Phase 8 status (t3/phase8-migration)

Delivered:

- [Portable views guide](../guides/portable-views.md): writing a component, the
  markup subset, the GPUI escape hatches, both leaves, each mechanical change of
  section 7 item 5 with before and after, and the differences between backends.
  Its Rust samples are copied from compiled files, and a test fails when they
  differ.
- `rake migrate portable`, which replaces the codemod deleted in step 9. It is a
  dry run unless `--write` is given. It renames the removed macros, finishes a
  component that already has `B: Backend`, routes `Signal::entity(…)` through
  `reactive::SignalExt`, and converts a component named with `--component` when
  nothing in it needs a person. Everything else is reported. Its audit asks the
  portable lowering about one tag or attribute at a time.
- `tests/portable-matrix`: the portable counter and widgets, the guide
  components and the codemod\x27s output, mounted on GPUI direct, zgx and the
  record backend from each backend\x27s conformance test.
- Diagnostics that name the escape hatch for `cx.listener`, non-text values
  among children, component tags in a concrete `view!`, a missing `Setup<B>`,
  GPUI element returns and properties, non-literal classes and computed button
  labels.

Where this differs from section 7:

- There is no `gpui::SignalExt` path. The trait is `rake::reactive::SignalExt`,
  and it belongs to the GPUI reactive signals. Portable signals have no entity.
- The codemod does not add `B: Backend` on its own. The author names each
  component, because making one generic breaks every concrete `view!` that uses
  its tag.

Gaps found:

- `nav`, `header`, `footer`, `main` and `aside` lowered to plain containers in
  portable markup, so their landmark roles were lost. Since
  t3/portable-landmarks they have the roles plain `view!` gives them on GPUI and
  in the record backend. zgx 0.1.3 has no landmark roles.
- A property of type `B::View` cannot be declared, because views are not
  `Clone`. A portable component has one markup slot, its `Children<B>`.
- A handler that returns a value, such as a bare `signal.update(…)`, is reported
  at the `#[component]` attribute rather than at the handler.
- The codemod parses and does not type-check. Build after `--write`.

Remaining for real application migration:

- In `examples/`, the dry run finds 44 `view!` invocations: 13 portable as
  written, 28 GPUI-only, 2 `view!(gpui)` and 1 `view!(zgx)`. It can rewrite none
  of the rest by itself.
- The most common blockers there are `cx.listener` (91), GPUI style closures
  (85), GPUI handles (21) and three-argument handlers (15). The applications
  keep state in entities, so moving one means moving its state to signals, which
  no codemod can do.
- Vocabulary the applications use and portable markup lacks: keyboard shortcut
  and description attributes, `message-key`, `tabindex`, text wrapping and
  truncation attributes, `class:*` toggles, images and links.
- Follow-up: port one real screen, for example part of `examples/notes`, to
  find which of these matter first.

### Pilot migration notes (t3/migrate-pilot)

`examples/preview` is the first application moved onto portable views: the whole
screen is one `B: Backend` component, mounted on all three backends by
`tests/portable-matrix`, and the GPUI host keeps the window backdrop, the palette
and the test's cover window. Side by side under Xvfb the old and new builds drew
identical pixels and answered click, Enter and wheel alike.

It was picked for being small (one screen, two listeners, four style closures,
one scroll handle). `distribution` is smaller but has no state to move, `desktop`
and `foundation` are mostly platform services, and `agent`, `kit`, `files`,
`file-icons`, `gpu-surface` and `inspector` are built on what portable markup
lacks.

Broken, and fixed here (GPUI direct):

- A plain container with `overflow-y-scroll` clipped and did not scroll: it got
  no element id, so GPUI kept no offset. No conformance case checks that a
  region scrolls.
- Portable views were absent from the inspector, although the backend declares
  `Capability::Inspection`. Migrating any application lost its ids, boxes and
  source picking. Containers, buttons and computed text are now reported.
- `rake migrate portable` did not report a computed button label when the same
  button's `on:click` was a `cx.listener`.

Friction found by the pilot and resolved since (t3/portable-friction):

- The inspector now gets fixed text, authored classes and style, and handlers
  from portable views, and the containers and buttons of `view!(gpui)`. Only
  with `devtools`; without it nothing is kept.
- A portable `button` takes a computed label.
- `theme::install_palette` installs an application's own light and dark themes,
  which follow the system like the built-in ones. The nine color roles are the
  same: more roles, or an application's own theme type, still have no portable
  form.
- A `for` loop takes any iterator of owned items.
- Keyed rows take the parent's direction and `gap`, and an empty list or branch
  takes no gap. A loop written directly as a component's children does not see
  the component's layout.

Resolved since (t3/portable-friction-codemod):

- `rake migrate portable` plans a `view!` in `impl Render`, which is how the
  application screens in `examples/` are written: a move to `view!(gpui)`, with
  the attributes that take the `gpui:` prefix. It rewrites nothing there.
- It says when a scroll handle only keeps the position and can be dropped.
- It reports a `for` written as a component's children.
- `HostSetup::window_effect` remembers the last value a window setting was given.
  The signal stays: it is how a component, which has no window, asks for one.

Friction that remains, roughly by how much it will matter:

- A `Render` view is planned, not rewritten. An automatic move could silently
  lose utilities outside the portable subset, which the codemod cannot yet tell
  apart, and it cannot see whether a component tag is backend-generic. On
  `examples/notes` the plan is 49 attribute renames and 9 lost landmarks.
- Views built outside `render`, in helper methods, are still judged as future
  components.

Not covered by this pilot: text input, images, links, focus handles, routing,
commands, async loading and compound components.

## Portable mount performance status (t3/portable-mount-perf)

With 1,000 rows on GPUI direct, mounting went from 2.9 times plain GPUI to 1.8
to 2.0 times, updates from about 2 times to 1.1 to 1.3 times, and live memory
after mount from 14.8 MB to 9.0 MB, against 9.2 MB for plain. With 100 rows,
mounting went from 2.7 times to 2.0 times and updates from about 1.8 times to 1.4
to 1.5 times. These are `function_components` headless medians on a shared Linux
box; the pull request has the runs.

The 1,000-row portable rows of those runs sat in one column, mostly outside the
window, because keyed rows did not follow their parent's `flex-wrap`. Plain
GPUI laid its rows out 20 to a line, all visible. Since t3/portable-friction the
rows follow the parent, and the benchmark asks for `flex-row` as plain does.
Measured that way, 1,000 rows hold 11.2 MB after mount against 9.2 MB for plain,
mount in 2.3 times and update in 1.4 to 1.7 times plain. Switching the layout
off gave the earlier allocations and memory exactly, so none of the difference
comes from the runtime.

Delivered:

- Computed text is a plain element, and a component root is a plain element that
  scopes element ids by its owner. Neither has a GPUI entity. Every view in a
  direct-lowered tree is uncached, so notifying the view that drew a node
  redraws what notifying an entity below it did.
- `SourceLocation` and utility names borrow compiled strings.
- Fewer copies and allocations in `rake-reactive`, the node registry and the
  generated component code.

Cached subtrees, if added, need an invalidation target at each cache boundary.
They should add an entity there, not one per node.

The benchmark's "mount" step replaces every row, so it includes disposal. Its
portable row also keeps two signals, a memo and a cleanup that the plain row has
no equivalent for. In a separate run, a diagnostic row without them mounted 1,000
rows at 1.6 times plain, against 1.9 times for the full row.

Follow-ups, each a larger change:

- Owner and observer storage. A row's owner allocates separate lists for nodes,
  observers, context and scoped children, and an effect allocates its callback,
  cleanup cell and record apart. Arena storage would remove most of these.
- Keyed rows. Every row creates a revision signal and provides it as context,
  whether or not anything inside reads it again.
- Layout. A portable container is a flex box where a plain `div()` is a block,
  which costs more in layout. Changing it would change how views lay out.

### Pilot migration notes (notes migration)

`examples/notes` is the second application on portable views. Its sidebar, note
list and open note are ten `B: Backend` components in `view/screen.rs`, mounted
on all three backends by `tests/portable-matrix`. The GPUI host keeps the
notebook, the keyboard shortcuts and focus, and the three text editors. It
describes what to show as one `Signal`, hands the editors down as context and
takes intents back over a channel.

`view!` in notes: 1 GPUI-only view before; 14 after, of which 10 are portable, 3
are the editor islands (focus handles) and 1 is the `view!(gpui)` host root (a
font style and a key listener). Under Xvfb the old and new builds drew
pixel-identical frames in 29 steps of clicking and typing.

Friction, roughly by cost:

- No portable text editor: textarea, focus handles, byte limits, grapheme
  editing and validators. This is why the editors and shortcuts stay GPUI.
- A portable handler gets no window or application context, so anything that
  touches the host is an intent.
- A property cannot name the backend parameter, and the diagnostic suggests
  unrelated fixes. There is one markup slot. Both lead to context.
- Branches, rows and `<native>` move what they name, and the errors point at the
  macro. A `view!` inside a block silently lowers as a GPUI view unless it says
  `portable`, which also requires the parameter to be named `B`.
- No conditional classes or selected state. Notes writes the box twice under
  `if`, inside an element that stays put so that focus does.
- A changed keyed item is rebuilt on zgx and record, which loses focus.
- `flush` during `gpui::setup` cleared the host's tracking, and only a debug
  warning said so. *Resolved, see the follow-ups below.*
- `<p>` is a flex row and `<button>` is not centred, unlike `view!`. Wrapped
  text stopped wrapping until notes asked for `flex-col`.
- A one-argument handler wrapped in a block, `{ let x = …; move |cx| … }`, is
  taken for two arguments and fails to compile. `move |_, cx|` works.
- The inspector reported no role, name or keyboard focus for portable
  `<button>` elements and text. *Resolved, see the follow-ups below.* Text
  still has no view tag.
- zgx 0.1.3 has no landmark roles.

The 1,000-row mount was measured again with temporary switches in
`function_components` (19 interleaved rounds, shared box, headless medians):

| Rows | Plain | Portable |
| --- | --- | --- |
| 20 to a line | 7.6 ms, 9.2 MB | 16.0 ms, 11.2 MB |
| One column, mostly outside the window | 6.0 ms, 7.0 MB | 13.9 ms, 9.0 MB |

So the rise recorded above, when portable rows started to follow their parent,
is the cost of painting every row, and plain pays it too: about 2 ms and 2.25 MB
on both. Giving the plain row a flex column, as a portable `div` is, added about
0.5 ms and 5 allocations a row. The flex box explains little of the remaining
gap.

### Follow-ups from the notes migration (resolved)

- **Flush during a setup.** `Runtime::flush` cleared the whole tracking stack
  when it returned, including a frame the caller had opened with `Cx::track`,
  which is how `gpui::setup` follows what a render reads. A flush now sets the
  caller's frames aside and restores them.
- **Markup in a `<button>`.** `Backend::button_with_children` takes element
  children on GPUI, zgx and record. Its default, for other backends, warns and
  builds a text button from the name. Such a button needs `aria-label` or
  `aria-labelledby`, and is laid out as a container. Text-only buttons are
  unchanged. Notes' cards and collection entries are `<button>` again.
- **Inspector.** A portable button was wrapped in a view that reports focus
  changes before the inspector saw it, so the boundary had no role, name or
  style. It is now reported inside that view, which also covers `view!(gpui)`
  elements with `on:focus`. Markup text is named by its words.

- **Strings in the accessibility tree.** GPUI has no node for a bare string, so
  portable text was missing from the platform tree. A portable string now builds
  the `gpui::Text` that `view!` uses, under an id from its slot (computed text)
  or its owner, location and occurrence (fixed text). It does so only on frames
  where `Window::is_a11y_active` holds, so other frames pay no id. With 100 and
  1,000 `function_components` rows, mount and update allocations and live memory
  are unchanged, with computed text and with a fixed string added to each row.
  The cost while a screen reader is attached is not measured. Checked against
  AT-SPI with `examples/notes`, which had no label nodes before and 33 after.
- **Inspector capture size.** `InspectTree` is one reply under 512 KiB and held
  256 boundaries at most. Its budget counted every float as 32 bytes, so it
  dropped boundaries from about 380 KB of JSON. It now measures the reply, omits
  the default style layer and unset values, gives up resolved styles before
  boundaries and has no boundary count of its own. `coverage` starts by naming
  anything left out. Notes with five notes went from 23 boundaries missing to
  none.

Still open: a portable `<p>` or `<h1>` has a label for each piece of text, where
`view!` composes one, and a portable heading is not named by its text.

