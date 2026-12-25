# Portable views

A portable component is written once and builds on GPUI, on zgx and on the
in-memory backend Rake tests with. This guide is for application authors: how
to write one, what stays GPUI-only, and how to move existing GPUI views over.

Portable views are experimental. `rake-view-core`, `rake-ui-core` and
`rake-zgx` are not published, so you depend on them from a checkout of this
repository. Every Rust sample below is copied from a file CI compiles;
`cargo test -p portable-matrix` fails when a sample and its source differ.

## Set up a component crate

Keep components in a crate that names no backend. Its manifest renames
`rake-view-core` to `rake`, so the same paths work in every leaf:

```toml
[dependencies]
rake = { package = "rake-view-core", path = "../rake/crates/rake-view", features = ["portable-macros"] }
rake-ui-core = { path = "../rake/crates/rake-ui-core" } # optional widgets
```

## Write a component

<!-- sample: tests/portable-matrix/src/guide.rs#component -->

```rust
/// A titled card around whatever the caller puts in it.
#[rake::component]
pub fn Panel<B: Backend>(
    title: String,
    children: rake::portable::Children<B>,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { cx =>
        <section class="flex flex-col gap-2 p-4 rounded-card border border-line">
            <h2 class="text-heading">{title}</h2>
            <div class="flex flex-col gap-1">{children}</div>
        </section>
    }
}

/// The body runs once per instance; the signals live as long as it does.
#[rake::component]
pub fn Tally<B: Backend>(step: u32, cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let label = cx.memo(move |cx| format!("Count: {}", count.get(cx)));

    rake::view! { cx =>
        <Panel title={"Tally".to_owned()}>
            <p>{label.get(cx)}</p>
            <button
                id="add"
                aria-label="Add"
                on:click={
                    move |cx| {
                        count.update(cx, |count| *count += step);
                    }
                }
            >
                "Add"
            </button>
        </Panel>
    }
}
```

- The backend parameter is bounded by `Backend`. `view!(portable …)` names it
  `B`, so use that name.
- `cx: &mut Setup<B>` is the last parameter and is named `cx`.
- A property cannot name the backend parameter, except `Children<B>`. Hand
  anything else that does, such as a function that builds a native field, down
  as context.
- A `<native>` expression, a branch and a row take what they name. For a value
  that is not `Copy`, such as an `Rc`, make one handle per use in a block
  around the view, and write `portable` there: a `view!` inside a block is not
  recognised as the component's own.
  `{ let field = field.clone(); rake::view! { portable cx => … } }`
- The body before `view!` runs once per instance. Signals and memos belong
  there. The `view!` at the end may run again.
- Properties are `Clone + 'static`. `#[prop(track)]` makes the body receive a
  `Memo<T>` that follows the parent.
- Read with `.get(cx)`, write with `.set(cx, value)` or
  `.update(cx, |value| …)`. `update` returns an `Option`, so a handler that
  calls it needs a block ending in `;`.
- Children arrive as `rake::portable::Children<B>` and are placed with
  `{children}` directly inside a container. A component takes one such
  property; there are no named markup slots.
- Using a tag needs both the component and its `…Props` type in scope.

A `Signal` passed as a property is a shared handle:

<!-- sample: tests/portable-matrix/src/guide.rs#signal-prop -->

```rust
/// A `Signal` passed down is a shared handle: either side may write it.
#[rake::component]
pub fn Disclosure<B: Backend>(open: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-1">
            <button
                id="details"
                aria-label="Details"
                on:click={
                    move |cx| {
                        open.update(cx, |open| *open = !*open);
                    }
                }
            >
                "Details"
            </button>
            if open.get(cx) {
                <p>"Shown"</p>
            }
        </div>
    }
}
```

## The portable markup subset

### Elements

| Tags | Become |
| --- | --- |
| `div`, `section`, `article` | containers |
| `ul`, `ol`, `li` | a list and its items |
| `p`, `h1` to `h6` | paragraphs and headings |
| `span`, `strong`, `em`, `br`, `label` | inline runs |
| `button`, `input` | controls |
| `nav`, `header`, `footer`, `main`, `aside` | the `navigation`, `banner`, `contentinfo`, `main` and `complementary` landmarks (not on zgx) |
| `native` | a backend's own view, where the backend is known |

`a`, `img`, `svg`, `hr`, embedded entities and `<view>` are not portable.

`{…}` among children is text and needs `Display`. Write `{count.get(cx)}`, not
`{count}`.

### Classes

`class` takes a string literal. To switch styles, write two elements with
literal classes under `if` or `match`. The utility names are the shared ones in
[view syntax](../view.md), and theme roles such as `bg-surface`, `text-ink`,
`border-line`, `rounded-card` and `text-heading` follow the
[theme](../theme.md). A utility a backend cannot paint is skipped there with one
warning per source line.

`hover:`, `active:`, `focus:`, `focus-visible:`, `disabled:` and `focus-ring`
work on every backend. Other variants, and stacked ones, are skipped.

A container is a column, and `flex` alone leaves it one, unlike GPUI's
`div().flex()`. Write `flex-row` for a row.

### Events

| Attribute | On |
| --- | --- |
| `on:click`, `on:secondary-click` | containers and buttons (`secondary-click` also inputs) |
| `on:key-down`, `on:key-up` | containers, buttons, inputs |
| `on:pointer-down`, `on:pointer-up`, `on:pointer-enter`, `on:pointer-leave` | containers, buttons, inputs |
| `on:focus`, `on:blur` | buttons and inputs |
| `on:input`, `on:change` | inputs |

A handler is `|| …`, `|cx| …` or `|event, cx| …`, with the neutral events of
`rake::portable`.

### Controls, roles and states

- A `button` requires `on:click`. Its text and `{expression}` children are its
  label. A computed label follows the signals it reads and also names the
  button, unless `aria-label` or `aria-labelledby` does.
- A `button` can also hold markup, such as an icon and text or a whole card:
  elements, `if`, `match`, `for`, components and `{children}`. Such a button
  needs `aria-label` or `aria-labelledby`, lays its content out as a `div` does
  (a column unless `flex-row`), and is one control, so put no button or input
  inside it.
- `<input>` is one line of text. `value` takes a `Signal<String>`; it needs
  `aria-label` or `aria-labelledby`, and accepts `placeholder` and `disabled`.
- `role` accepts `button`, `checkbox`, `switch`, `link`, `heading`, `list`,
  `listitem`, `article`, `group`, `textbox`, `tab`, `navigation`, `banner`,
  `contentinfo`, `main`, `complementary` and `alert`.
- As in GPUI\x27s `view!`, a `header` or `footer` is a landmark wherever it is, also
  inside a `section` or `article`, where HTML would not make it one. Write `div`
  for a header that is only layout.
- Names and states: `aria-label`, `aria-labelledby` (literal ids in the same
  `view!`), `aria-checked`, `aria-expanded`, `aria-selected` and `disabled`.
- Buttons, inputs and elements with `on:click` take keyboard focus. Tab and
  Shift-Tab move it, and Enter and Space click.

<!-- sample: tests/portable-matrix/src/guide.rs#button-markup -->

```rust
/// Markup in a button is laid out as in a `div`, and `aria-label` names it.
#[rake::component]
pub fn Star<B: Backend>(starred: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    let label = cx.memo(move |cx| if starred.get(cx) { "Unstar" } else { "Star" });

    rake::view! { cx =>
        <button
            id="star"
            aria-label={label.get(cx)}
            class="flex flex-row items-center gap-2 px-3 py-2 rounded-control border border-line"
            on:click={
                move |cx| {
                    starred.update(cx, |starred| *starred = !*starred);
                }
            }
        >
            <span class="text-accent">"★"</span>
            <span>{label.get(cx)}</span>
        </button>
    }
}
```

### Differences from `view!`

- A `<button>` holding only text is a plain box, not a centred flex row. Add
  `flex flex-row items-center justify-center`.
- A `<button>` holding markup is a column unless it says `flex-row`. In `view!`
  it stays a plain box.
- A `role="button"` element needs `cursor-pointer`. A `<button>` has it.
- A `<p>` or `<span>` is a flex row, so inline runs sit side by side. A
  paragraph of plain text needs `flex flex-col` to wrap.

### Keyed loops and control flow

`if`, `if let` and `match` work as in Rust. A branch that shows nothing takes no
space, not even one of the parent's gaps. A branch with several nodes puts them
in a row of their own.

A `for` loop has one element child with a stable `id` taken from the data. It
loops over any iterator of owned items, such as a `Vec` or a range; write
`.cloned()` after `.iter()`. The rows follow the direction and `gap` of the
element the loop is written in. A loop written directly as a component's
children is the exception: wrap it in an element with those classes. Items are
`Clone + PartialEq`, so a backend can tell which rows changed:

zgx and the recording backend rebuild a row whose item changed, which drops
keyboard focus inside it. To keep focus, let the items hold only what
identifies a row and read the rest through memos inside the row component.

<!-- sample: tests/portable-matrix/src/guide.rs#plan -->

```rust
/// Items of a keyed loop are compared to tell which rows changed.
#[derive(Clone, PartialEq)]
pub struct Plan {
    id: u32,
    name: &'static str,
}
```

<!-- sample: tests/portable-matrix/src/guide.rs#markup -->

```rust
#[rake::component]
pub fn Signup<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let name = cx.signal(String::new());
    let agreed = cx.signal(false);
    let status = cx.signal(String::new());
    let waiting = cx.memo(move |cx| !agreed.get(cx));

    let plans = cx.signal(vec![
        Plan {
            id: 1,
            name: "Free",
        },
        Plan {
            id: 2,
            name: "Team",
        },
    ]);

    rake::view! { cx =>
        <div class="flex flex-col gap-2 p-4">
            <h2 class="text-heading">"Sign up"</h2>
            <input
                aria-label="Name"
                placeholder="Your name"
                value={name}
                on:input={move |event, cx| status.set(cx, format!("Typing {}", event.text))}
            />
            <div
                id="terms"
                role="checkbox"
                aria-label="Accept the terms"
                aria-checked={agreed.get(cx)}
                class="px-2 py-1 rounded-control border border-line hover:bg-surface-raised focus-ring"
                on:click={
                    move |cx| {
                        agreed.update(cx, |agreed| *agreed = !*agreed);
                    }
                }
            >
                "Accept the terms"
            </div>
            <ul class="flex flex-col gap-1">
                for plan in plans.get(cx) {
                    <li id={plan.id}>{plan.name}</li>
                }
            </ul>
            <button
                id="join"
                aria-label="Join"
                class="px-3 py-2 rounded-control border border-line disabled:opacity-50"
                disabled={waiting.get(cx)}
                on:click={move |cx| status.set(cx, "Joined".to_owned())}
            >
                "Join"
            </button>
            if agreed.get(cx) {
                <p class="text-ink-muted">"Thank you"</p>
            }
            <p>{status.get(cx)}</p>
        </div>
    }
}
```

## What stays GPUI-only

GPUI handles (focus, scroll, keymaps), typed actions, `Entity` values, style
closures, `cx.listener` and three-argument handlers are not portable. The
compiler rejects each in portable markup and names the way out. There are two.

### `view!(gpui setup => …)` in a `Render` implementation

Here the view is concrete: it may borrow `self`, place any GPUI element with
`{…}`, host portable components, and use `gpui:focus`, `gpui:key-context`,
`gpui:style`, `gpui:role`, `gpui:aria-label`, `gpui:aria-description`,
`gpui:aria-keyshortcuts`, `gpui:aria-expanded`, `gpui:scroll`, `gpui:tooltip`,
`gpui:tab-navigation` and `gpui:on-<event>`.

<!-- sample: crates/rake/tests/portable_guide.rs#gpui-host -->

```rust
impl Render for Toolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);

        rake::view!(gpui setup =>
            <div class="flex flex-col gap-2">
                for tool in &self.tools {
                    <button
                        id={*tool}
                        aria-label={*tool}
                        gpui:on-click={
                            let tool = *tool;

                            cx.listener(move |this, _, _, cx| {
                                this.picked = Some(tool);
                                cx.notify();
                            })
                        }
                    >
                        {*tool}
                    </button>
                }
                <Meter percent={40} />
                {gpui::div().child("Any GPUI element")}
            </div>
        )
    }
}
```

A change the host makes to portable signals while it renders reaches
conditionals and loops once effects run. To show it in the same frame, call
`rake::portable::gpui::runtime(cx).flush()` after the change and before the
`view!` that shows it. The flush leaves what `gpui::setup` is tracking alone.

Plain `view!` still has the full GPUI syntax, for views that need none of this.

### `<native>` inside a component

A component that names its backend's native view may embed one. It builds only
where that type matches:

<!-- sample: crates/rake/tests/portable_guide.rs#native -->

```rust
/// GPUI is the backend whose native view is `AnyElement`, so this component
/// builds only there, and the compiler says so anywhere else.
#[rake::component]
fn Meter<B: Backend<NativeView = AnyElement>>(percent: u16, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-1">
            <span>"Disk"</span>
            <native>
                {
                    gpui::div()
                        .w(px(f32::from(percent)))
                        .h(px(4.))
                        .debug_selector(|| "meter".into())
                        .into_any_element()
                }
            </native>
        </div>
    }
}
```

### Window effects and your own palette

A portable component has no window. Keep the choice in a `Signal` that the
component writes, and apply it in the host that owns the window, as
`examples/preview` does for its backdrop. `setup.window_effect` remembers the value
it last applied at that call, and runs the closure after the render when it
differs:

<!-- sample: examples/preview/src/main.rs#window-effect -->

```rust
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);
        // The component writes this; reading it here renders the host again.
        let blurred = setup.signal(true);
        let wanted = blurred.get(setup.cx());

        setup.window_effect(window, cx, wanted, |blurred, window, _| {
            window.set_background_appearance(if blurred {
                gpui::WindowBackgroundAppearance::Blurred
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            });
        });

        rake::view!(gpui setup =>
            <PreviewScreen blurred={blurred} />
        )
    }
}
```

`theme::install` takes a light or dark preference, or follows the system. For
your own colors, `theme::install_palette` also takes a `Palette`: a light and a
dark `Theme`, each made from a preset. Custom colors then follow the system as
the built-in ones do, `theme::set_mode` still switches them, and
`theme::set_palette` replaces them. A theme keeps its nine color roles; you
choose their values.

<!-- sample: examples/preview/src/main.rs#palette -->

```rust
/// Installs the fixture's palette. Its surfaces are translucent, so the native
/// window backdrop shows through them.
fn install_palette(window: &mut Window, cx: &mut App) {
    let runtime = rake::portable::gpui::runtime(cx);
    let mut dark = Theme::dark();

    dark.colors.surface = Color::rgba(0x15, 0x23, 0x32, 0x66);
    dark.colors.surface_raised = Color::rgba(0x30, 0x47, 0x66, 0x88);
    dark.colors.ink = Color::rgb(0xff, 0xff, 0xff);
    dark.colors.accent = Color::rgb(0x28, 0x57, 0xa4);

    // The fixture is always dark. Under `ModePreference::System` it would take
    // the light theme of the palette in a light appearance.
    let palette = Palette {
        dark,
        ..Palette::default()
    };

    theme::install_palette(cx, window, runtime, ModePreference::Dark, palette);
}
```

### Text and screen readers

On GPUI, every string of portable markup is a `Label` in the accessibility tree,
as it is in `view!`: literal text, `{…}` strings and button labels. A string is
given its element id only while something reads the window, so it costs no id
otherwise.

Two things still differ from `view!`. A `<p>` or `<h1>` there composes its
pieces into one label, and names the heading with it. A portable one has a label
for each piece, and a heading takes its name only from `aria-label`.

### Inspector

With `devtools`, the GPUI inspector lists the containers, buttons, inputs and
text of portable components and of `view!(gpui)` markup, with their `id`, box,
markup location, classes and handlers. A string from `{…}` in `view!(gpui)` is
listed too. A button reports its role, accessible name and focusability. Text
reports the `Label` role and its words as its name. zgx has no inspection.

## Run it

### GPUI

<!-- sample: examples/portable-widgets-gpui/src/main.rs#host -->

```rust
struct GalleryHost;

impl Render for GalleryHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);

        rake::view!(gpui setup =>
            <Gallery/>
        )
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    rake::App::new(APPLICATION_ID)
        .window_options(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(80.), px(100.)),
                size: size(px(420.), px(520.)),
            })),
            ..Default::default()
        })
        .root(|_, window, cx| {
            let runtime = rake::portable::gpui::runtime(cx);

            theme::install(cx, window, runtime, ModePreference::System);

            cx.new(|_| GalleryHost).into()
        })
        .run()?;

    Ok(())
}
```

```sh
cargo run -p portable-widgets-gpui
```

### zgx

<!-- sample: examples/portable-widgets-zgx/src/main.rs#mount -->

```rust
struct GalleryMount;

impl ZgxRouteMount<Destination> for GalleryMount {
    fn mount(
        &self,
        _destination: &Destination,
        _prepared: PreparedPage,
        context: ZgxMountContext<Destination>,
    ) -> Result<rake_zgx::zgx::compose::View, MountError> {
        let tasks = context
            .tasks
            .ok_or_else(|| MountError("the zgx window task spawner is unavailable".into()))?;
        let runtime = ZgxHooks::new(tasks).runtime();
        let mut cx = runtime.root_cx();

        theme::install(&mut cx, &context.runtime, ModePreference::System);

        Ok(mount::<ZgxBackend>(
            &runtime,
            context.runtime.clone(),
            |setup| Gallery::<ZgxBackend>::new(GalleryProps {}).instantiate(setup),
        ))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    App::builder(GalleryMount)
        .window_options(rake_zgx::zgx_desktop::WindowOptions {
            title: "Portable widgets zgx".into(),
            width: 420.,
            height: 520.,
            ..Default::default()
        })
        .build()?
        .run(Destination::Gallery)?;

    Ok(())
}
```

zgx has its own nested workspace, `crates/rake-zgx`, with its own lockfile,
because zgx currently conflicts with the rest of the dependency graph. The root
workspace does not build it, so pass the manifest:

```sh
cargo run --manifest-path crates/rake-zgx/Cargo.toml -p portable-widgets-zgx
```

A zgx application joins that workspace or keeps its own, and depends on
`rake-zgx` instead of `rake`. On Linux the build also needs the D-Bus
development package (`libdbus-1-dev` on Ubuntu). CI builds zgx on macOS.

## Move a GPUI view over

```sh
rake migrate portable src            # print what would change
rake migrate portable src --write    # apply what is certain
rake migrate portable src --component Greeting --write
```

It parses the source and never builds it, so build afterwards. It rewrites only
what follows from the source and prints the rest as `manual` or `degrades`.
It converts `#[component]` functions only. For a screen written inside a
`Render` implementation it prints a plan instead: how to move its `view!` to
`view!(gpui setup => …)`, which attributes take the `gpui:` prefix there, and
what has no counterpart. From that host, split markup into components one at a
time. It also says when a `scroll={&handle}` only keeps the scroll position, so
that the handle can go.
Move one component at a time, leaves first: once a component is generic, a plain
`view!` can no longer use its tag, and the command lists those places.

### Add `B: Backend` and the neutral context

Before:

<!-- sample: crates/rake-cli/src/migrate/fixtures/before.rs -->

```rust
use rake::reactive::Setup;

#[rake::component]
pub fn Greeting(title: String, start: u32, cx: &mut Setup) -> impl rake::gpui::IntoElement {
    let taps = cx.signal(0_u32);
    let total = cx.memo(move |cx| start + taps.get(cx));

    rake::view! {
        <div class="flex flex-col gap-2 p-4">
            <h2>{title}</h2>
            <span>"Total " {total}</span>
            <button
                id="tap"
                aria-label="Tap"
                on:click={
                    move |_, _, cx| {
                        taps.update(cx, |taps| *taps += 1);
                    }
                }
            >
                "Tap"
            </button>
            <button
                id="reset"
                aria-label="Reset"
                on:click={
                    move |_, _, cx| {
                        taps.set(cx, 0);
                    }
                }
            >
                "Reset"
            </button>
        </div>
    }
}
```

After `--component Greeting --write`:

<!-- sample: crates/rake-cli/src/migrate/fixtures/after.rs -->

```rust
#[rake::component]
pub fn Greeting<B: rake::portable::Backend>(
    title: String,
    start: u32,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    let taps = cx.signal(0_u32);
    let total = cx.memo(move |cx| start + taps.get(cx));

    rake::view! {
        <div class="flex flex-col gap-2 p-4">
            <h2>{title}</h2>
            <span>"Total " {total.get(cx)}</span>
            <button
                id="tap"
                aria-label="Tap"
                on:click={
                    move |cx| {
                        taps.update(cx, |taps| *taps += 1);
                    }
                }
            >
                "Tap"
            </button>
            <button
                id="reset"
                aria-label="Reset"
                on:click={
                    move |cx| {
                        taps.set(cx, 0);
                    }
                }
            >
                "Reset"
            </button>
        </div>
    }
}
```

It does this only when every property is a primitive, a string or a `Vec` or
`Option` of them, the body before `view!` is nothing but `cx.signal` and
`cx.memo`, and the markup is already portable. Handlers of the form
`|_, _, cx|` that only read and write signals become `|cx|`.

A component that already has `B: Backend` is finished without being named: its
`Setup`, `children`, return type and `view!` selector are rewritten.

### Children

Before:

<!-- sample: crates/rake/tests/portable_guide.rs#children-before -->

```rust
use rake::reactive::Children;

#[rake::component]
pub fn Card(heading: String, children: Children) -> impl IntoElement {
    rake::view! {
        <div class="flex flex-col gap-2">
            <h2>{heading}</h2>
            <div>{children}</div>
        </div>
    }
}
```

After:

<!-- sample: tests/portable-matrix/src/guide.rs#children-after -->

```rust
#[rake::component]
pub fn Card<B: Backend>(
    heading: String,
    children: rake::portable::Children<B>,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-2">
            <h2>{heading}</h2>
            <div>{children}</div>
        </div>
    }
}
```

`Vec<AnyElement>` and `reactive::Children` both become `Children<B>`. Other
element-valued properties have no portable form.

### `Signal::entity`

Only GPUI signals have an entity, through the `reactive::SignalExt` trait. The
command rewrites `Signal::entity(…)` to `SignalExt::entity(…)`; for a method
call it asks you to import the trait. Portable code reads with `.get(cx)`
instead.

<!-- sample: crates/rake/tests/portable_guide.rs#signal-entity -->

```rust
use rake::gpui::{App, Entity};
use rake::reactive::{Signal, SignalExt};

/// A GPUI-only helper that needs the entity behind a signal.
pub fn backing(count: Signal<u32>, cx: &App) -> Entity<u32> {
    count.entity(cx)
}
```

### Split GPUI-only markup

This is a change you make by hand. Before:

<!-- sample: crates/rake/tests/portable_guide.rs#split-before -->

```rust
fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    rake::view! {
        <button id="save" style={|s| s.w(px(120.))} on:click={cx.listener(Self::save)}>
            "Save"
        </button>
    }
}
```

After:

<!-- sample: crates/rake/tests/portable_guide.rs#split-after -->

```rust
fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    let mut setup = rake::portable::gpui::setup(window, cx);

    rake::view!(gpui setup =>
        <button
            id="save"
            gpui:style={|element| element.w(px(120.))}
            gpui:on-click={cx.listener(Self::save)}
        >
            "Save"
        </button>
    )
}
```

### Removed macros

`rake_zgx::view!` is `rake::view!(zgx => …)` and `native_view!` is `view!`. The
command renames both. There is no deprecation period.

## Differences between backends

| Feature | GPUI | zgx | record (tests) |
| --- | --- | --- | --- |
| Scroll regions | scroll | one warning, no scrolling | one warning, no scrolling |
| Box shadows | one warning, not painted | the same | the same |
| Button paint | only its classes | zgx's button styles under its classes | only its classes |
| Landmarks | reported | zgx has none: a named one is a group, an unnamed one is not reported | reported |
| Changed keyed item | reactive nodes are kept and re-run | the row node is replaced; component state is kept | rebuilt under the same owner |
| Context a component provides around its `{children}` | not seen by them | the same | the same |
| Pointer position | per event | click uses the last tracked position; enter and leave report the last one seen | per event |
| `on:click` and `on:pointer-up` | click runs first | pointer-up runs first | pointer-up runs first |
| Unmounting | dropping a `DirectRoot` keeps its owner; dispose it | the node's owner is disposed | the owner is disposed |
| Skipped items in inspection metadata | not recorded | not recorded; no inspection | recorded |
| Text input | GPUI Base field | zgx editor | test double |

zgx also warns about and skips selected-text color, percent font sizes, gaps and
radii, and mixed-unit border widths. On GPUI, keys a text field binds, such as
Backspace and the arrows, do not reach `on:key-down`, and a press on something
that cannot take focus leaves focus where it was.

Missing on every backend: textarea, selection and caret APIs, password and
other input types, IME composition events, focus handles and autofocus, `<a>`
with a destination, images and icons, `<label for>`, virtual lists, menus,
tooltips, drag and drop, a route or window contract for portable views, and, on
GPUI, composed paragraphs and heading names taken from their text.
