//! Renderer-neutral theme tokens for portable Rake views.
//!
//! `rake-theme` is the shared half of RFC Phase 5 ("Neutral theme"): token
//! values, light/dark presets, and reactive installation through
//! `rake-reactive`. It deliberately depends on neither GPUI nor zgx; each
//! backend converts [`Theme`] values into its own types inside its portable
//! adapter (`rake-gpui`, `rake-zgx`).
//!
//! Views refer to tokens through theme-token utilities such as `bg-surface`,
//! `text-ink`, `border-line`, `rounded-control`, and `text-body`. The
//! portable style layer keeps those utilities symbolic (`StyleProperty`
//! theme variants); backends resolve them
//! against the installed [`Theme`] when they apply styles.
//!
//! # Invalidation
//!
//! [`install`] stores the theme as a [`Signal`] in the installing owner's
//! scoped context and registers a keep-alive observer, so replacing the theme
//! marks the runtime dirty and schedules the backend flush that re-renders
//! dependents. See `docs/theme.md` for the full contract.

use std::time::Duration;

use rake_reactive::{Cx, Signal};
use rake_view_core::portable::Color;

pub use rake_view_core::portable::{ThemeColor, ThemeRadius, ThemeText};

/// A resolved light or dark palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Light palette.
    Light,
    /// Dark palette.
    Dark,
}

/// The user's appearance preference before system resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModePreference {
    /// Follow the operating system or window appearance.
    #[default]
    System,
    /// Always use the light palette.
    Light,
    /// Always use the dark palette.
    Dark,
}

/// A neutral text style: logical pixel size, line height, and weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeStyle {
    /// Font size in logical pixels.
    pub size: f32,
    /// Line height in logical pixels.
    pub line_height: f32,
    /// Font weight (CSS-style value, e.g. 400 or 600).
    pub weight: u16,
}

/// Neutral color tokens. Fields match [`ThemeColor`] one to one; `line` is the
/// hairline border color used by `border-line`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorTokens {
    /// Page background surface.
    pub surface: Color,
    /// Raised overlay surface.
    pub surface_raised: Color,
    /// Primary text and icon color.
    pub ink: Color,
    /// Secondary text and icon color.
    pub ink_muted: Color,
    /// Accent or brand color.
    pub accent: Color,
    /// Text and icons drawn on `accent`.
    pub accent_ink: Color,
    /// Focus ring and highlight color.
    pub focus: Color,
    /// Destructive or error color.
    pub danger: Color,
    /// Hairline border color.
    pub line: Color,
}

/// Neutral corner-radius tokens in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusTokens {
    /// Interactive controls such as buttons and inputs.
    pub control: f32,
    /// Cards, panels, and other raised surfaces.
    pub card: f32,
}

/// Neutral typography scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypographyTokens {
    /// Default reading text.
    pub body: TypeStyle,
    /// Secondary or metadata text.
    pub caption: TypeStyle,
    /// Emphasized heading text.
    pub heading: TypeStyle,
}

/// A named step on the neutral spacing scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpacingStep {
    /// 2 logical pixels.
    Xxs,
    /// 4 logical pixels.
    Xs,
    /// 8 logical pixels.
    Sm,
    /// 12 logical pixels.
    Md,
    /// 16 logical pixels.
    Lg,
    /// 24 logical pixels.
    Xl,
    /// 32 logical pixels.
    Xxl,
}

/// Neutral spacing tokens in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingTokens {
    /// Smallest step.
    pub xxs: f32,
    /// Extra-small step.
    pub xs: f32,
    /// Small step.
    pub sm: f32,
    /// Medium step.
    pub md: f32,
    /// Large step.
    pub lg: f32,
    /// Extra-large step.
    pub xl: f32,
    /// Largest step.
    pub xxl: f32,
}

impl SpacingTokens {
    /// Returns the pixel value for `step`.
    pub fn get(&self, step: SpacingStep) -> f32 {
        match step {
            SpacingStep::Xxs => self.xxs,
            SpacingStep::Xs => self.xs,
            SpacingStep::Sm => self.sm,
            SpacingStep::Md => self.md,
            SpacingStep::Lg => self.lg,
            SpacingStep::Xl => self.xl,
            SpacingStep::Xxl => self.xxl,
        }
    }
}

/// Neutral motion durations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionTokens {
    /// Short feedback such as hover or press.
    pub fast: Duration,
    /// Standard transitions.
    pub base: Duration,
    /// Emphasized or large-surface transitions.
    pub slow: Duration,
}

/// A fully resolved neutral theme. All fields are public so applications can
/// derive custom palettes from [`Theme::light`] or [`Theme::dark`].
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// The resolved mode these tokens belong to.
    pub mode: Mode,
    /// Color tokens.
    pub colors: ColorTokens,
    /// Spacing tokens.
    pub spacing: SpacingTokens,
    /// Corner-radius tokens.
    pub radii: RadiusTokens,
    /// Typography scale.
    pub typography: TypographyTokens,
    /// Motion durations.
    pub motion: MotionTokens,
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

/// The mode `preference` selects when the system appearance is `system_dark`.
fn selected_mode(preference: ModePreference, system_dark: bool) -> Mode {
    match preference {
        ModePreference::System if system_dark => Mode::Dark,
        ModePreference::System | ModePreference::Light => Mode::Light,
        ModePreference::Dark => Mode::Dark,
    }
}

/// An application's own light and dark themes. A backend's `install_palette`
/// resolves the appearance preference against them, so custom colors follow
/// the system as the built-in ones do. For a look that does not change with the
/// appearance, set both to the same theme.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// The theme of the light appearance.
    pub light: Theme,
    /// The theme of the dark appearance.
    pub dark: Theme,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            light: Theme::light(),
            dark: Theme::dark(),
        }
    }
}

impl Palette {
    /// The theme `preference` selects, using `system_dark` for
    /// [`ModePreference::System`]. Its [`Theme::mode`] is the one selected,
    /// whichever preset the theme was made from.
    pub fn resolve(&self, preference: ModePreference, system_dark: bool) -> Theme {
        let mode = selected_mode(preference, system_dark);

        let theme = match mode {
            Mode::Light => &self.light,
            Mode::Dark => &self.dark,
        };

        Theme {
            mode,
            ..theme.clone()
        }
    }
}

impl Theme {
    /// The built-in light palette.
    pub fn light() -> Self {
        Self {
            mode: Mode::Light,
            colors: ColorTokens {
                surface: Color::rgb(255, 255, 255),
                surface_raised: Color::rgb(248, 250, 252),
                ink: Color::rgb(15, 23, 42),
                ink_muted: Color::rgb(100, 116, 139),
                accent: Color::rgb(37, 99, 235),
                accent_ink: Color::rgb(255, 255, 255),
                focus: Color::rgb(59, 130, 246),
                danger: Color::rgb(220, 38, 38),
                line: Color::rgb(226, 232, 240),
            },
            spacing: SpacingTokens {
                xxs: 2.0,
                xs: 4.0,
                sm: 8.0,
                md: 12.0,
                lg: 16.0,
                xl: 24.0,
                xxl: 32.0,
            },
            radii: RadiusTokens {
                control: 6.0,
                card: 10.0,
            },
            typography: TypographyTokens {
                body: TypeStyle {
                    size: 14.0,
                    line_height: 20.0,
                    weight: 400,
                },
                caption: TypeStyle {
                    size: 12.0,
                    line_height: 16.0,
                    weight: 400,
                },
                heading: TypeStyle {
                    size: 18.0,
                    line_height: 26.0,
                    weight: 600,
                },
            },
            motion: MotionTokens {
                fast: Duration::from_millis(100),
                base: Duration::from_millis(200),
                slow: Duration::from_millis(300),
            },
        }
    }

    /// The built-in dark palette.
    pub fn dark() -> Self {
        Self {
            mode: Mode::Dark,
            colors: ColorTokens {
                surface: Color::rgb(9, 9, 11),
                surface_raised: Color::rgb(24, 24, 27),
                ink: Color::rgb(250, 250, 250),
                ink_muted: Color::rgb(161, 161, 170),
                accent: Color::rgb(59, 130, 246),
                accent_ink: Color::rgb(255, 255, 255),
                focus: Color::rgb(96, 165, 250),
                danger: Color::rgb(239, 68, 68),
                line: Color::rgb(39, 39, 42),
            },
            ..Self::light()
        }
    }

    /// Returns the built-in palette for a resolved mode.
    pub fn for_mode(mode: Mode) -> Self {
        match mode {
            Mode::Light => Self::light(),
            Mode::Dark => Self::dark(),
        }
    }

    /// Resolves a [`ModePreference`], using `system_dark` for
    /// [`ModePreference::System`].
    pub fn for_preference(preference: ModePreference, system_dark: bool) -> Self {
        Self::for_mode(selected_mode(preference, system_dark))
    }

    /// Resolves a color role.
    pub fn color(&self, role: ThemeColor) -> Color {
        match role {
            ThemeColor::Surface => self.colors.surface,
            ThemeColor::SurfaceRaised => self.colors.surface_raised,
            ThemeColor::Ink => self.colors.ink,
            ThemeColor::InkMuted => self.colors.ink_muted,
            ThemeColor::Accent => self.colors.accent,
            ThemeColor::AccentInk => self.colors.accent_ink,
            ThemeColor::Focus => self.colors.focus,
            ThemeColor::Danger => self.colors.danger,
            ThemeColor::Line => self.colors.line,
        }
    }

    /// Resolves a corner-radius role in logical pixels.
    pub fn radius(&self, role: ThemeRadius) -> f32 {
        match role {
            ThemeRadius::Control => self.radii.control,
            ThemeRadius::Card => self.radii.card,
        }
    }

    /// Resolves a text-style role.
    pub fn text_style(&self, role: ThemeText) -> TypeStyle {
        match role {
            ThemeText::Body => self.typography.body,
            ThemeText::Caption => self.typography.caption,
            ThemeText::Heading => self.typography.heading,
        }
    }
}

/// Installs `theme` on `cx`, returning the signal holding it.
///
/// The signal is provided as scoped context so descendants can find it via
/// [`current`]. A keep-alive observer is registered so that replacing the
/// theme always marks the runtime dirty: backends flush once and re-render
/// every registered root, which re-resolves theme-token styles. Adapters may
/// implement finer-grained invalidation later without changing this contract.
pub fn install(cx: &mut Cx, theme: Theme) -> Signal<Theme> {
    let signal = cx.signal(theme);

    cx.provide(signal);

    cx.effect(move |cx| {
        let _ = signal.get(cx);
    });

    signal
}

/// Returns the theme signal installed by [`install`] on this owner or an
/// ancestor, if any.
pub fn current(cx: &Cx) -> Option<Signal<Theme>> {
    cx.context()
}

/// Returns the currently installed theme, or [`Theme::default`] when no theme
/// was installed. Used by backends as the fallback for theme-token styles.
pub fn resolve(cx: &Cx) -> Theme {
    current(cx).map_or_else(Theme::default, |signal| signal.get(cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rake_reactive::Runtime;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn presets_resolve_every_role() {
        for mode in [Mode::Light, Mode::Dark] {
            let theme = Theme::for_mode(mode);

            assert_eq!(theme.mode, mode);

            assert_eq!(theme.color(ThemeColor::Surface), theme.colors.surface);
            assert_eq!(theme.color(ThemeColor::Ink), theme.colors.ink);
            assert_eq!(theme.color(ThemeColor::Line), theme.colors.line);

            for role in [ThemeRadius::Control, ThemeRadius::Card] {
                assert!(theme.radius(role) > 0.0);
            }

            for role in [ThemeText::Body, ThemeText::Caption, ThemeText::Heading] {
                let style = theme.text_style(role);

                assert!(style.size > 0.0 && style.line_height >= style.size);
            }
        }

        assert_ne!(Theme::light().colors.surface, Theme::dark().colors.surface);
        assert_eq!(
            Theme::for_preference(ModePreference::Dark, false).mode,
            Mode::Dark
        );
        assert_eq!(
            Theme::for_preference(ModePreference::System, true).mode,
            Mode::Dark
        );
        assert_eq!(
            Theme::for_preference(ModePreference::System, false).mode,
            Mode::Light
        );
    }

    #[test]
    fn install_provides_signal_and_invalidates_dependents() {
        let runtime = Runtime::new();
        let mut cx = runtime.root_cx();

        let theme = install(&mut cx, Theme::light());

        assert_eq!(current(&cx).map(|s| s.get(&cx)), Some(Theme::light()));
        assert_eq!(resolve(&cx).mode, Mode::Light);

        let runs = Rc::new(Cell::new(0_usize));
        let observed = Rc::clone(&runs);

        cx.effect(move |cx| {
            observed.set(observed.get() + 1);
            let _ = theme.get(cx);
        });
        runtime.flush();

        assert_eq!(runs.get(), 1);

        theme.set_if_changed(&cx, Theme::dark());
        runtime.flush();

        assert_eq!(runs.get(), 2, "theme replacement must invalidate effects");
        assert_eq!(resolve(&cx).mode, Mode::Dark);

        theme.set_if_changed(&cx, Theme::dark());
        runtime.flush();

        assert_eq!(runs.get(), 2, "equal themes must not invalidate");
    }

    #[test]
    fn a_palette_resolves_by_preference_and_appearance() {
        let mut dark = Theme::light();

        dark.colors.accent = Color::rgb(1, 2, 3);

        let palette = Palette {
            dark,
            ..Palette::default()
        };

        assert_eq!(
            palette.resolve(ModePreference::System, false),
            Theme::light()
        );

        for (preference, system_dark) in [
            (ModePreference::System, true),
            (ModePreference::Dark, false),
        ] {
            let theme = palette.resolve(preference, system_dark);

            // Made from the light preset, and still reported as dark.
            assert_eq!(theme.mode, Mode::Dark);
            assert_eq!(theme.colors.accent, Color::rgb(1, 2, 3));
        }
    }

    #[test]
    fn resolve_defaults_without_install() {
        let runtime = Runtime::new();
        let cx = runtime.root_cx();

        assert_eq!(resolve(&cx), Theme::light());
    }
}
