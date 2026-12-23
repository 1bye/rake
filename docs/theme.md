# Neutral theme

Portable views style themselves with theme tokens instead of hard-coded
colors, typography sizes, or radii. `rake-theme` (`crates/rake-theme`) is the
renderer-neutral half of that contract: it depends on `rake-reactive` and
`rake-view-core` only, never on GPUI or zgx. Each backend converts the same
[`Theme`] values into its own types inside its portable adapter.

## Tokens

A [`Theme`] is fully resolved — it always describes exactly one
[`Mode`] (`Light` or `Dark`):

- **colors** ([`ColorTokens`]): `surface`, `surface_raised`, `ink`,
  `ink_muted`, `accent`, `accent_ink`, `focus`, `danger`, `line`;
- **radii** ([`RadiusTokens`]): `control` (buttons, inputs) and `card`
  (panels, raised surfaces), in logical pixels;
- **typography** ([`TypographyTokens`]): `body`, `caption`, and `heading`
  [`TypeStyle`]s carrying logical-pixel size, line height, and weight together;
- **spacing** ([`SpacingTokens`]): the `xxs`–`xxl` scale;
- **motion** ([`MotionTokens`]): `fast`, `base`, and `slow` durations.

`Theme::light()` and `Theme::dark()` are the built-in presets;
`Theme::for_mode` and `Theme::for_preference` resolve a [`ModePreference`]
(`System`, `Light`, `Dark`) against a system-dark flag. All fields are public,
so applications can derive custom palettes from a preset.

## Using tokens in views

Theme-token utilities keep their meaning symbolic in the portable style
layer (`StyleProperty::Themed*`), so one class string works on every backend:

| Utility | Resolves to |
| --- | --- |
| `bg-surface`, `bg-surface-raised`, `bg-ink`, `bg-ink-muted`, `bg-accent`, `bg-accent-ink`, `bg-focus`, `bg-danger`, `bg-line` | [`Theme::color`] of the role as background |
| `text-<role>` (same role names) | foreground color |
| `text-body`, `text-caption`, `text-heading` | [`Theme::text_style`] (size, line height, weight) |
| `border-<role>` | border color |
| `rounded-control`, `rounded-card` | [`Theme::radius`] |

An unrecognized token (for example `bg-not-a-token`) stays an
`Unsupported` style item: the backend skips it and logs a deduplicated
warning instead of failing compilation.

The portable widgets in `crates/rake-ui-core` use only these token utilities for
color, type and radius, so replacing the theme restyles them.

## Installing a theme

Install once per portable runtime, on the root context, before constructing
views:

```rust
let mut ncx = runtime.root_cx();
let theme = rake_theme::install(&mut ncx, rake_theme::Theme::for_mode(rake_theme::Mode::Dark));
```

`install` stores the theme as a `Signal<Theme>` in scoped context
(`rake_theme::current` / `rake_theme::resolve` read it) and registers a
keep-alive observer. Replace it with `theme.set_if_changed(&cx, new_theme)`;
reading the current value is `rake_theme::resolve(&cx)`, which falls back to
`Theme::default()` (the light preset) when nothing is installed.

## Backend conversion

- **GPUI** (`rake::portable::theme` in `rake-gpui`):
  `theme::install(cx, window, runtime, ModePreference::System)` installs the
  theme and tracks `Window::observe_window_appearance`, re-resolving the
  signal when the OS appearance changes under `System`.
  `theme::set_mode` switches the preference at runtime. Token styles resolve
  inside `PortableRoot::render`, so GPUI types (`Hsla`, `px`, `FontWeight`)
  are only produced at render time.
- **zgx** (`rake-zgx` portable adapter): the first themed style in an owner
  subtree bridges the neutral `Signal<Theme>` into a zgx signal with a
  copy-out effect (the same pattern `bound_text` uses). Token styles are
  applied through `View::reactive_style`, so a theme change re-runs only the
  style computation, not the view tree.

## Invalidation semantics

Replacing the theme signal marks its observers dirty, which schedules the
backend flush:

- **GPUI**: every flush notifies all tracked `PortableRoot`s, so the whole
  portable tree re-renders and every theme-token style re-resolves. This is
  whole-root invalidation; granular per-element style invalidation is a later
  optimization. Direct roots (`DirectRoot`) are not tracked, so a change of the
  installed theme also redraws every window.
- **zgx**: the copy-out effect rewrites the bridged zgx signal, which
  re-evaluates the `reactive_style` closures on affected views only.

Mode switches are just theme replacements: on GPUI they arrive through window
appearance observation or `theme::set_mode`; on zgx the leaf currently pins a
fixed palette because zgx exposes no window-appearance hook to the mount path
yet.
