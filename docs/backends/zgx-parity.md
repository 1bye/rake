# zgx portable adapter parity audit

Phase 4 of `docs/rfcs/renderer-agnostic-views.md`. This audit compares three
lowerings of the same view vocabulary:

- **`expand_zgx`** — `crates/rake-view-syntax/src/view/zgx.rs`, the concrete
  `rake::view!(zgx => ...)` emitter that step 9 of
  `docs/rfcs/direct-view-lowering.md` folds into the shared emitter.
- **`ZgxBackend`** — `crates/rake-zgx/src/portable.rs`, the portable
  `Backend` implementation driven by `expand_portable`
  (`view!(portable cx => ...)`, `#[rake::component]`).
- **`GpuiDirectBackend`** — `crates/rake-gpui/src/portable_direct.rs`, the
  reference semantics the portable contract is written against.

"Blocks fold" marks gaps that must close (or be explicitly accepted) before
`view!(zgx => ...)` can route through `ZgxBackend` in step 9.

## Feature matrix

| Feature | `expand_zgx` | `ZgxBackend` before | `ZgxBackend` after | GPUI direct | Blocks fold? |
| --- | --- | --- | --- | --- | --- |
| Static text | `compose::text` | `compose::text` | same | `div().child(&str)` | no |
| Bound text `{expr}` | `text_signal` reading **zgx** signals in a zgx effect | neutral effect → copy-out zgx signal → `text_signal` | same | neutral effect → `BoundTextNode` entity | **yes — see signal bridge** |
| Containers (`div`, `section`, `article`, `p`, `h1`–`h6`, `ul`/`ol`, `li`, `span`, `strong`, `em`, `br`) | native compose constructors + `.role()`/`.heading()` on text leaves | `compose::row/column/overlay` + kind styles; **dropped `id`, `aria-label`, and all semantic roles** | roles/heading/id/aria-label mapped; kind-based default direction matches GPUI | `div().flex()` + `base_direction` + semantic element | no |
| Buttons | `compose::button()` + `.on_click`/`.on_click_with`, `.disabled_when`, `.accessible_label_when` | `compose::button()` + `.on_click`, default modifiers/position/button | `on_click_with` modifiers + tracked pointer position; `.id` | `div` + click/key handlers, full `ClickEvent` | no |
| Container events (`on:click`, `on:key-down`, `on:key-up`) | `.on_click_with`, filtered `.on_event` for every documented zgx event name | **warn-once unsupported** | click/key-down/key-up bridged to neutral `ClickEvent`/`KeyEvent`; other names stay compile errors in `expand_portable` | full `EventHandlers` on any element | no |
| Keyed lists (`for`) | `compose::keyed` + `HashMap` item store, `.contents()` on the region | `compose::keyed` + neutral copy-out; manual owner disposal on key removal; **row owners leaked on region unmount** | `compose::keyed` + `Context::retain(OwnerGuard)` per row; unmount-safe disposal | `KeyedRowsNode` entity; dispose on removal | no |
| Conditionals (`if`/`match`) | `child_when` (no else) or `compose::switch(...).contents()` | `compose::keyed` + generation counter; manual owner disposal; **branch owner leaked on unmount** | `compose::switch(...).contents()` + `OwnerGuard`; old owner disposed before replacement build | `ConditionalNode` entity; dispose before rebuild | no |
| Mount/unmount disposal | n/a (zgx-native; `Ui::remove` drops node resources) | zgx subscriptions dropped; **neutral effects/signals/tasks leaked** — `bound_text`, keyed/conditional copy-out effects stayed registered on the parent owner | `ZgxBackend::root` wraps the tree in `compose::component` retaining an `OwnerGuard` for a dedicated child owner; `Ui::remove` drops it → `dispose_owner` recursion cancels tasks, runs cleanups, drops signals | `DirectRoot` entity lifecycle | **yes** |
| Task cancellation (`cx.spawn`) | n/a | `ZgxHooks::spawn_local` → `zgx_desktop::TaskSpawner::spawn_scoped`; cancelled via owner task drop — worked only where owners were disposed | same mechanism, now reached on every unmount path | GPUI task retention | no |
| Theme tokens (`Themed*` styles) | n/a (concrete emitter has no token classes; rejects them) | neutral `Signal<Theme>` → zgx signal bridge → `reactive_style` | same + `portable::theme` module | same tokens resolved per render | no |
| Theme mode following | n/a | pinned `Theme::dark()` — "zgx exposes no window-appearance hook" | `portable::theme::install(cx, zgx, ModePreference)` follows `Themes::system_appearance` via `follow_system` + a zgx→neutral sync effect; `set_mode` switches | `theme::install(cx, window, runtime, preference)` + `observe_window_appearance` | no |
| Native embeds (`<native>`) | expression passthrough | `compose::component` wrapper | same | passthrough | no |
| Components (`ZgxComponent`, `#[rake::component]`) | typed struct + `into_view`, `children: Vec<View>` | `#[rake::component]` → `instantiate(&mut Setup<B>)` | same; example now mounts through `portable::mount` | same | no |
| Styles | `.style(Styles)` closure + literal class utilities | `apply_zgx_style` over `StyleProperty` | extended: `AlignItems`, `Justify`, `Flex` shorthand, all `FlexDirection` variants, `FlexBasis` auto/percent, percent/auto padding & margin, percent min/max, non-uniform `border_edges`, auto sizing | `apply_style` full `StyleProperty` | no |
| Scroll (`overflow-*-scroll`) | rejected ("scroll utilities" unsupported) | warn-once unsupported | warn-once unsupported (zgx scroll is a region wrapper, not a style; `Capability::Scroll` not advertised) | `overflow` styles | no |
| Shadow / selected-text color | n/a | warn-once unsupported | warn-once unsupported | `Capability::Shadow` gated | no |
| Inspection capability | n/a | `Capabilities::EMPTY` | `Capabilities::EMPTY` | `Capability::Inspection` | no |
| Duplicate keyed ids | zgx `assert_eq!` panic | `HashMap` dedup → zgx assert panic | same (matches GPUI direct's explicit panic) | explicit panic | no |

## Step-9 fold blockers

1. **Signal/effect bridge direction.** `expand_zgx` expressions read **zgx**
   signals inside zgx-tracked closures (`text_signal`, `child_when`,
   `switch`, `keyed` selectors). `expand_portable` expressions read **neutral**
   signals inside neutral effects that copy out to zgx signals. A
   `view!(zgx => ...)` tree lowered through `ZgxBackend` would evaluate
   `{zgx_signal.get()}` inside a *neutral* effect: the read subscribes nothing
   (the neutral runtime cannot see zgx dependencies), so the text freezes at
   its first value — silently. This phase does not change that; step 9 must
   either migrate zgx call sites to neutral signals (`portable cx =>` style
   context) or add a zgx→neutral read bridge. Everything else in this audit
   is backend work; this one is a lowering/vocabulary decision.
2. **Retained-region lowering.** Resolved this phase: `conditional` now uses
   `compose::switch` (the same primitive `expand_zgx` uses for `if`/`else`
   and `match`), and `keyed` keeps `compose::keyed`. Both retain per-branch
   and per-row neutral owners through `Context::retain` guards, so removal
   and unmount dispose exactly once.
3. **Mount/unmount disposal.** Resolved for trees mounted through
   `portable::mount` (which calls `Backend::root`): the root view is wrapped
   in `compose::component` whose mount context retains an `OwnerGuard` for a
   dedicated child owner. `Ui::remove`/`unmount` drops retained resources on
   the whole subtree, so the neutral owner subtree — effects, signals,
   tasks, cleanups — is disposed recursively. Trees constructed by calling
   `Backend` constructors directly on `runtime.root_cx()` (the pre-existing
   example pattern) still pin effects to the runtime root; `portable::mount`
   is the supported entry point and the example now uses it.
4. **`keyed` region `.contents()`.** `expand_zgx` calls `.contents()` on the
   keyed region, which makes the region lay out as its *last* child and
   overlays earlier rows at its origin — correct only for single-row or
   absolutely-positioned content. `ZgxBackend::keyed` deliberately does not
   set `contents`: the region stays a column, matching GPUI's sibling-row
   semantics. Step 9 must pick one behavior when unifying; the portable
   choice follows the reference backend.

## Remaining gaps (post-phase-4)

- **zgx→neutral signal reads** (blocker 1 above) — needs a step-9 decision,
  not backend code.
- **`expand_zgx`-only surface** stays unsupported in the portable path by
  design: `on:event` raw `InputEvent` stream, pointer/focus/blur/text
  events, `aria-description`/`aria-expanded`/`role`/`select-text`/`wrap`/
  `ellipsis`/`max-lines`/`focusable`/`disabled`/`style` attributes. The
  portable vocabulary (`expand_portable`) rejects these at compile time, so
  they never reach `ZgxBackend`; closing them is a vocabulary expansion, not
  adapter parity.
- **Scroll regions**: `Overflow::*::Scroll` warns once; zgx scrolling is a
  `compose::scroll` region wrapper requiring an offset `Signal`, not a
  style. `Capability::Scroll` is not advertised.
- **Non-uniform border widths with mixed units** and percent font sizes,
  gaps, radii warn once (zgx setters are px-only outside the mapped cases).
- **Retained-row prop freshness**: like `expand_zgx`, a retained keyed row
  keeps the item value it was built with; updated item data must flow through
  signals inside the row. GPUI direct re-reads stored values per render — a
  mount-once vs re-render asymmetry already accepted by the RFC.
- **Key-event `text`**: mapped from `Key::Character` only; zgx delivers
  committed text as separate `InputEvent::Text`/`ImeCommit` events which the
  portable vocabulary does not surface.
- **Click position/button**: zgx `Activate` carries no coordinates; position
  is the last tracked pointer position on the node and button is always
  `Primary` (zgx activates only on primary press or keyboard).
- **Secondary-button clicks** do not activate zgx nodes, so portable
  `on_click` never reports `PointerButton::Secondary`.
