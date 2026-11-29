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
| Theme, widgets and `view!` | zgx views use backend-native primitives. GPUI theme tokens, widgets, event contexts, style presets and generated `view!` builders remain in the GPUI/backend-specific crates. |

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

- `view!` lowering for zgx. This needs mount-time construction rules,
  signal-aware text/styles, explicit capture/re-evaluation semantics, keyed
  reconciliation and stable authored source spans.
- Theme and widget parity. zgx examples currently style with backend-native
  primitives rather than Rake theme tokens.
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
