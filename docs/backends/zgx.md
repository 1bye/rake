# zgx backend

Status: phase 1 is implemented by `crates/rake-zgx` and demonstrated by
`examples/zgx-hello`. The backend is experimental and is not feature parity
with `rake-gpui`.

Phase 1 proves the architecture proposed by the original spike: routing,
commands, services, storage, diagnostics, tasks, guarded quit and local control
remain in `rake-core`; zgx owns native windows and the UI event loop; a small
integration crate maps Rake's route and window lifecycles onto zgx's retained
scene.

## Run the example

```sh
cargo run --manifest-path crates/rake-zgx/Cargo.toml -p rake-zgx-hello --locked
```

Click **Fetch HTTP status**. The window shows the committed logical status
route, the HTTP status and the HTTP diagnostic record count. The last status is
kept in a typed in-memory store for the process.

Set `RAKE_DEV_CONTROL=1` before launch to enable Rake's private local transport,
then use the Rake CLI while the window is open:

```sh
rake ctl --instance example.zgx-hello tabs list
rake ctl --instance example.zgx-hello tasks list
rake ctl --instance example.zgx-hello commands list
rake ctl --instance example.zgx-hello commands run spike.fetch --args null
rake ctl --instance example.zgx-hello commands run spike.last-status --args null
```

`spike.fetch` runs the same managed task as the window button, which makes the
example controllable in automated smoke tests. `spike.last-status` returns
`null` before a fetch and the stored status after completion.

## What phase 1 covers

- `rake-zgx` depends on `rake-core`, zgx and zgx-desktop only. It never depends
  on GPUI, `rake-gpui` or the `rake-app` facade, and
  `scripts/check-zgx-dependencies.sh` enforces that graph.
- `ZgxRouteMount` is the narrow route contract. Fallible asynchronous
  preparation produces owned data; synchronous mount construction consumes that
  data and returns a declarative zgx `View`; the router receives a disposable
  retained mount handle.
- zgx windows implement Rake's `WindowHost` open/close/activate contract. User
  close requests go through `Router::request_host_close`; closing the final
  window starts guarded application quit. The platform window closes only when
  the router approves close or quit reaches `QuitPhase::Ready`.
- Rake's router and optional local control server run in an application-owned
  local executor. Open zgx windows pump that executor on their UI tasks, so the
  driver is not owned by the first window's task spawner and can survive while
  secondary windows remain open.
- Retained route entries are keyed by stable `EntryId`. zgx keeps each entry's
  local state while history retention hides it with display-none style;
  selection restores the retained subtree. Disposal removes the keyed child.
- Headless unit tests cover route mounting, presentation changes, disposal,
  fake native close/activation, and final-close guarded quit without opening a
  real window.

## Core hooks used

The existing `RouteMount` and `WindowHost` contracts were sufficient. Two
existing but previously hidden `rake-core` methods are now documented public
native-backend hooks:

- `Router::set_host_attached` records whether any physical host window exists.
- `Router::request_host_close` starts guarded close for a user-initiated native
  close request.

No GPUI behavior or public GPUI API changed.

## Adapter boundaries after phase 1

| Capability | Current boundary |
| --- | --- |
| Application lifecycle and real windows | `rake-zgx` implements the neutral `WindowHost` open/close/activate contract and forwards close, attach/detach visibility and committed quit decisions. zgx 0.1.3 does not expose a reactive minimize/occlusion signal, so continuous host visibility, window-state persistence and standalone unmanaged windows remain follow-up work. |
| Routed presentation | `ZgxRouteMount` implements the shared prepare/mount lifecycle with owned prepared data, stable entry identity and a disposable mount handle. GPUI's `RouteViews`/`Page` path is unchanged. |
| Tasks and async view state | Rake managed tasks run on the backend-owned local executor. zgx examples update signals explicitly; there is not yet a zgx equivalent of GPUI's `RuntimeContext::action`/loading view binding. |
| Inspection and devtools | Diagnostics, IPC and wire snapshots are reused from core. zgx has no element capture, geometry/focus picking, style editing or source attribution provider yet. |
| Development reload | Core entry callbacks, checkpoint capture and transactional restore are available headlessly. zgx still needs quiescence coordination, provisional restored mounts and readiness reporting after attachment. |
| Menus and shortcuts | Command schemas, presentation data and dispatch are reusable. zgx menu projection, action registration and key binding validation are not implemented. |
| Theme, widgets and `view!` | The portable path bridges `rake-theme` tokens into zgx `reactive_style` and follows system appearance through `rake_zgx::portable::theme::install`; concrete `view!(zgx => ...)` lowering, widgets, event contexts and style presets remain backend-specific. |


## `view!` lowering

Phase 3 moves the zgx lowering into the unified `rake::view!` compiler. All
backends parse the same `rake-view-syntax` tree. The tree exposes
backend-neutral element kinds, attributes, control-flow nodes, source spans
and layout ranges; literal utility syntax is validated by the shared class
validator, after which each backend lowering emits the utilities it supports.

Backend selection is explicit source syntax, not feature-based: concrete zgx
applications write `rake::view!(zgx => ...)`. That invocation expands only to
`zgx::compose::View` construction. Enabling or depending on `rake-zgx` never
changes an unqualified GPUI `rake::view!`, and no feature unification can flip
a GPUI application to zgx output. Backend-generic portable components instead
use `rake::view!(portable cx => ...)` or `#[rake::component]` with a
`<B: Backend>` parameter.

The concrete zgx lowering evaluates element construction once when the Rust
expression runs; zgx mounts and retains the described nodes later. The following inputs
are captured once in authored order: element kinds, literal text, static class
and `style` transformations, ids and roles, component properties, and event
handler values. Positions whose zgx API is reactive follow the signals they
read:

- expression text children become zgx bound text;
- button `disabled` and accessible labels become reactive zgx bindings;
- conditional selectors and match scrutinees are evaluated by zgx effects;
- keyed list iterators are re-evaluated by the list's zgx effect.

Those reactive closures must own `'static` data, normally by cloning zgx
signals before the invocation. zgx does not clone arbitrary application values for the
lowering.

Event handlers are retained with the zgx node and are dropped when the node or
its owning conditional/keyed scope is removed. `on:click` accepts a zero-argument
handler or a one-argument handler receiving zgx `Modifiers`. `on:event` and the
supported `on:key-down`, `on:key-up`, `on:pointer-down`, `on:pointer-up`,
`on:pointer-move`, `on:pointer-enter`, `on:pointer-leave`, `on:pointer-cancel`,
`on:focus`, and `on:blur` names accept a zero-argument handler or a
one-argument handler receiving `&mut zgx::input::EventContext`. `on:input` (or
`on:text`) listens for zgx `Text` and `ImeCommit` events. GPUI's
three-argument `(event, window, app)` handlers are intentionally rejected.

Conditionals use zgx's retained regions. An `if` without `else` lowers to
`child_when`; two-way `if` and `match` lower to `switch(...).contents()`. Each
branch must contain exactly one element, text node, or expression; write an
explicit container for multiple siblings rather than letting the macro guess a
layout direction. Match selectors must be `Clone + PartialEq + 'static`, as zgx
requires. Guards are unsupported in this phase because they are not part of
zgx's selector equality and could otherwise go stale.

A `for` loop lowers to zgx `keyed`. Phase 2 supports one element root per row
and a simple identifier pattern such as `for row in rows.get()`. The row root's
explicit `id` expression is the reconciliation key; it is never derived from
position. It must be an owned `Clone + Eq + Hash + 'static` value, and items
must be owned `Clone + PartialEq + 'static` values. Borrowed keys such as
`&row.id` cannot satisfy that ownership boundary; clone non-`Copy` key fields in
the key expression, for example `id={row.id.clone()}`. The macro keys rows by
evaluating the iterator in the keyed effect and compares each item with the one
last shown under its key. An equal row keeps its zgx node, local state,
subscriptions and event bindings, including across reorder. A changed item
replaces the row node with a newly built one, so state local to the replaced
node (component signals, focus) is not carried over. Duplicate keys panic. zgx's
keyed region is itself a column layout box; this is an upstream structural
difference from GPUI's direct sibling expansion and is documented rather than
hidden.

Uppercase components construct the typed Rust struct as in the shared grammar
and then call `rake_zgx::ZgxComponent::into_view`. Paired tags supply
`children: Vec<zgx::compose::View>`; markup-valued properties evaluate to one
`View`. Components can use `zgx::compose::component` internally when they need
a mount context. Properties and defaults are captured once.

All macro-generated nodes and errors use the authored token spans where proc
macro spans are available. Unsupported constructs are compile errors rather
than silent mis-lowerings. In particular this phase rejects retained GPUI
`<view>` entities, images, SVGs, horizontal rules, links and inline rich-text
formatting, conditional/variant classes, theme-token classes, dynamic class
selectors, interaction variants, scroll utilities, shadows, GPUI focus/scroll handles and actions, tooltips,
drag/drop, keyed-loop patterns other than one identifier, guarded match arms,
and multi-sibling conditional or loop bodies. Landmark containers whose GPUI
role has no zgx equivalent (`main`, `nav`, `header`, `footer` and `aside`) are
also rejected rather than approximated.

One ownership boundary remains explicit follow-up work: zgx conditional and
keyed builders are repeatable `FnMut` constructors. Rows can use their item
values naturally, but movable captures placed inside reactive or event closures
in those repeatable constructors currently produce Rust ownership errors rather
than the lowering's clearer macro diagnostic. Cloning such captures once before
`view!` is sufficient for ordinary non-repeating trees; the capture hoisting
needed inside repeatable branches is not complete in this phase.

The initial utility mapping covers flex direction/wrap, alignment and
justification, growth and shrinkage, pixel/rem sizing and spacing, fractional
width/height, full sizes, overflow hidden, positioning, padding, margins, gaps,
border widths and literal colors, radius, opacity, font weight/size/family,
text alignment/wrapping, cursors, and visibility. `rem` is lowered at the
common 16 px root size because zgx 0.1.3 style setters accept logical points;
theme-dependent rem sizing remains follow-up work.

## Portable adapter parity (phase 4)

`ZgxBackend` (`crates/rake-zgx/src/portable.rs`) implements the renderer-neutral
`Backend` v2 contract for `view!(portable cx => ...)` and `#[rake::component]`
trees. Phase 4 closed the gaps that blocked folding `expand_zgx` into the
shared `expand_portable` emitter; the full feature matrix lives in
[`zgx-parity.md`](zgx-parity.md).

- Construction goes through `rake_zgx::portable::mount`, which routes the
  component through `Backend::root`. The root view is a `compose::component`
  retaining an owner guard, so `Ui::remove`/unmount disposes the whole
  neutral owner subtree — effects, signals, spawned tasks and cleanups —
  exactly once. Keyed rows and conditional branches retain their own guards
  through `compose::keyed`/`compose::switch` mount contexts.
- `on:click`, `on:key-down` and `on:key-up` deliver neutral
  `ClickEvent`/`KeyEvent` data; `rake_zgx::portable::theme::install`
  resolves `ModePreference` against the zgx runtime's system appearance.
- Headless tests cover keyed reorder state retention, branch/row disposal,
  task cancellation on unmount, mount/unmount baseline counts and theme
  replacement.

The one step-9 blocker that is not backend work: `expand_zgx` expressions
read zgx signals inside zgx-tracked closures, while the portable path reads
neutral signals bridged outward — lowering `view!(zgx => ...)` through
`ZgxBackend` would freeze bound text. Step 9 must migrate call sites to
neutral signals or add a zgx-to-neutral read bridge.

## Follow-on risks and effort

- **Small:** keep the backend dependency graphs enforced in CI, preserve facade
  imports and reuse command/transport/scheduler contracts.
- **Medium:** wire window-state persistence, menus, shortcuts, activation and
  host visibility parity. Exercise repeated close, cancellation, guard denial
  and background ownership before claiming full host parity.
- **Large:** implement zgx `view!` lowering and reload reattachment. Supporting
  both retained zgx state and GPUI frame-time builders is the largest
  follow-on, especially when stable identity must survive conditional updates.
  Accessibility and inspection need per-backend tests for focus, geometry,
  source attribution and unsupported operations.

## Lockfile decision

`rake-zgx` and `examples/zgx-hello` are excluded from the main workspace and
share `crates/rake-zgx/Cargo.lock`. This keeps zgx-taffy and wgpu 29 out of the
main workspace resolution instead of adding another wgpu line beside the
versions already used by GPUI.

zgx-desktop 0.1.3 has a Linux-only exact `blocking = 1.6.2` dependency. Cargo
resolves target-specific dependencies even when building on macOS, so the exact
pin participates in the zgx lockfile. `rake-core` accepts blocking 1.6 or
later; the main lockfile still selects blocking 1.7.0 while the zgx lockfile
selects 1.6.2. Revisit this when zgx upstream relaxes the pin or when one app
needs GPUI and zgx in the same resolution.

## Remaining gaps

- Reactive theme-token classes, dynamic class selectors and interaction variants
  in the zgx `view!` lowering. Static literal classes are implemented first.
- Capture hoisting for movable values used by event/reactive closures inside
  repeatable conditional and keyed branch constructors.
- Theme and widget parity beyond the portable token bridge. Concrete zgx
  views still style with backend-native primitives; widget parity
  (scroll regions, menus, inputs) is not implemented.
- Menus and shortcuts. Command presentation data is reusable, but zgx menu and
  keybinding projection is not implemented.
- Inspection and devtools. zgx needs stable node keys, revisions, geometry,
  focus/picking operations and unsupported-operation reporting.
- Development reload reattachment. Checkpoint capture/restore is in core, but
  zgx must coordinate quiescence, provisional restored mounts and readiness.
- Window-state persistence, continuous minimize/occlusion visibility and full
  window behavior parity.
- `zgx-dom`/web. Browser mounting, history, storage, user activation and
  inspection need a separate spike.
- CI cannot open a real window headlessly. Native CI builds and lints the
  backend; runtime window behavior is verified locally on macOS.
