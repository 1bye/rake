//! The class utilities each widget paints with.
//!
//! Colors, radii and type styles are theme tokens, resolved by the backend
//! against the installed [`rake_theme::Theme`]. Spacing uses the exact scale
//! utility that equals each [`SpacingStep`] of the default theme; the portable
//! vocabulary has no spacing-token utility, so an application that changes
//! [`rake_theme::SpacingTokens`] does not move widgets.
//!
//! Every string here must be understood by the portable interpreter. A test
//! fails on any utility it would skip.

use std::panic::Location;

use rake::portable::{SourceLocation, Style, UtilityUse};
use rake_theme::SpacingStep;

/// The caller's markup location, used to identify retained nodes and to report
/// skipped utilities.
#[track_caller]
pub(crate) fn caller() -> SourceLocation {
    let location = Location::caller();

    SourceLocation::new(location.file(), location.line(), location.column())
}

/// Interprets a utility string as the portable lowering would.
pub(crate) fn style(classes: &str, location: &SourceLocation) -> Style {
    let utilities = classes
        .split_whitespace()
        .map(|class| UtilityUse::new(class, location.clone()))
        .collect::<Vec<_>>();

    Style::from_utilities(&utilities)
}

/// The gap utility equal to `step`.
pub fn gap(step: SpacingStep) -> &'static str {
    match step {
        SpacingStep::Xxs => "gap-0.5",
        SpacingStep::Xs => "gap-1",
        SpacingStep::Sm => "gap-2",
        SpacingStep::Md => "gap-3",
        SpacingStep::Lg => "gap-4",
        SpacingStep::Xl => "gap-6",
        SpacingStep::Xxl => "gap-8",
    }
}

/// The padding utility equal to `step`.
pub fn padding(step: SpacingStep) -> &'static str {
    match step {
        SpacingStep::Xxs => "p-0.5",
        SpacingStep::Xs => "p-1",
        SpacingStep::Sm => "p-2",
        SpacingStep::Md => "p-3",
        SpacingStep::Lg => "p-4",
        SpacingStep::Xl => "p-6",
        SpacingStep::Xxl => "p-8",
    }
}

/// Geometry and type shared by every button.
pub(crate) const BUTTON: &str = "flex items-center justify-center px-3 py-2 rounded-control \
                                 border text-body";

/// The label half of a checkbox.
pub(crate) const CHECK_LABEL: &str = "flex items-center px-1 py-1 rounded-control border \
                                      border-surface bg-surface text-body";

/// The box half of a checkbox.
pub(crate) const CHECK_BOX: &str = "flex items-center justify-center size-4 shrink-0 \
                                    rounded-control border text-caption";

/// A checkbox box that is on.
pub(crate) const CHECK_ON: &str = "border-accent bg-accent text-accent-ink";

/// A checkbox box that is off.
pub(crate) const CHECK_OFF: &str = "border-ink-muted bg-surface text-ink";

/// Added to a control that accepts activation.
pub(crate) const ACTIVATABLE: &str = "cursor-pointer";

/// The colors of a disabled button or checkbox box, whatever its variant or
/// value. Muted by tokens alone, so a theme decides how faint it is.
pub(crate) const DISABLED: &str = "border-line bg-surface-raised text-ink-muted";

/// A horizontal hairline.
pub(crate) const RULE_HORIZONTAL: &str = "w-full h-[1px] shrink-0 bg-line";

/// A vertical hairline, stretched by the row that holds it.
pub(crate) const RULE_VERTICAL: &str = "w-[1px] shrink-0 bg-line";

/// A text field with its visible label above it.
pub(crate) const FIELD_GROUP: &str = "flex flex-col gap-1";

/// Geometry and type of a text field.
pub(crate) const FIELD: &str = "px-2 py-1 rounded-control border text-body";

/// The colors of a text field that takes input.
pub(crate) const FIELD_ENABLED: &str = "border-line bg-surface text-ink";

/// One row of a list.
pub(crate) const LIST_ROW: &str = "flex flex-row items-center gap-2 py-1";

#[cfg(test)]
mod tests {
    use rake::portable::{Length, StyleProperty};

    use super::*;
    use crate::{ButtonVariant, Surface, TextRole, Tone};

    const STEPS: [SpacingStep; 7] = [
        SpacingStep::Xxs,
        SpacingStep::Xs,
        SpacingStep::Sm,
        SpacingStep::Md,
        SpacingStep::Lg,
        SpacingStep::Xl,
        SpacingStep::Xxl,
    ];

    fn properties(classes: &str) -> Vec<StyleProperty> {
        style(classes, &SourceLocation::default())
            .items
            .into_iter()
            .map(|item| item.property)
            .collect()
    }

    #[test]
    fn every_widget_utility_is_portable() {
        let mut classes = vec![
            BUTTON,
            CHECK_LABEL,
            CHECK_BOX,
            CHECK_ON,
            CHECK_OFF,
            ACTIVATABLE,
            DISABLED,
            RULE_HORIZONTAL,
            RULE_VERTICAL,
            LIST_ROW,
            FIELD_GROUP,
            FIELD,
            FIELD_ENABLED,
            "text-caption text-ink text-ink-muted",
        ];

        classes.extend(
            [
                ButtonVariant::Primary,
                ButtonVariant::Secondary,
                ButtonVariant::Ghost,
                ButtonVariant::Danger,
            ]
            .map(ButtonVariant::colors),
        );
        classes.extend(
            [
                TextRole::Body,
                TextRole::Label,
                TextRole::Caption,
                TextRole::Heading(2),
            ]
            .map(TextRole::classes),
        );
        classes.extend([Tone::Default, Tone::Muted, Tone::Accent, Tone::Danger].map(Tone::classes));
        classes.extend([Surface::Page, Surface::Card].map(Surface::classes));
        classes.extend(STEPS.map(gap));
        classes.extend(STEPS.map(padding));

        for classes in classes {
            for property in properties(classes) {
                assert!(
                    !matches!(property, StyleProperty::Unsupported(_)),
                    "{classes}: {property:?}"
                );
            }
        }
    }

    #[test]
    fn spacing_utilities_equal_the_theme_tokens() {
        let spacing = rake_theme::Theme::light().spacing;

        for step in STEPS {
            let [StyleProperty::Gap(length)] = properties(gap(step))[..] else {
                panic!("{step:?} is not a gap utility");
            };

            assert_eq!(length.logical_px(16.), Some(spacing.get(step)), "{step:?}");

            let [StyleProperty::Padding(edges)] = properties(padding(step))[..] else {
                panic!("{step:?} is not a padding utility");
            };

            assert_eq!(
                edges.top.and_then(|length: Length| length.logical_px(16.)),
                Some(spacing.get(step)),
                "{step:?}"
            );
        }
    }
}
