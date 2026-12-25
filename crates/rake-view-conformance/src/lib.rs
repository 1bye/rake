//! Shared headless conformance suite for portable view backends.
//!
//! The cases in [`cases`] are written once against the portable vocabulary and
//! run against every backend through a [`Harness`]. A case drives a mounted
//! tree the way a user does (pointer and key events at painted positions,
//! signal writes) and reads back only what the renderer actually presents:
//! text, painted boxes and, where the renderer exposes it headlessly,
//! accessibility nodes.
//!
//! A backend test file is one [`conformance_suite!`] invocation plus its
//! harness and its list of [`KnownGap`]s. A gap is not a skip: the case still
//! runs and must fail with the documented symptom. A gap that stops failing
//! fails the suite, so the list cannot go stale.
//!
//! Markers: cases locate elements by giving them a theme-token background
//! (`bg-accent`, `bg-danger`, ...) and asking the harness for the painted
//! boxes of that colour.

pub mod cases;
mod warnings;

use rake::portable::{Backend, Color, Cx, Key, Modifiers, Setup, ThemeColor, UnsupportedOperation};

pub use warnings::{Warning, capture_warnings};

/// The view type produced by a harness's backend.
pub type ViewOf<H> = <<H as Harness>::Backend as Backend>::View;

/// One painted box, in logical pixels relative to the window origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Painted {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
    /// Corner radius.
    pub radius: f32,
    /// Border width of the top edge.
    pub border_width: f32,
    /// Border colour, when the box has a border.
    pub border_color: Option<Color>,
}

impl Painted {
    /// The centre of the box.
    pub fn center(self) -> (f32, f32) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }
}

/// One node of the accessibility tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accessible {
    /// Neutral role name: the ARIA spelling, except `list-item`; `group` for a
    /// named element without a role; else the backend's own spelling.
    pub role: String,
    /// Accessible name.
    pub name: String,
    /// The checked state, for a checkbox or switch.
    pub checked: Option<bool>,
    /// Whether the node reports itself disabled.
    pub disabled: bool,
    /// The expanded state, when the element has one.
    pub expanded: Option<bool>,
    /// The selected state, when the element has one.
    pub selected: Option<bool>,
}

impl Accessible {
    /// An enabled node with no state.
    pub fn new(role: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            name: name.into(),
            checked: None,
            disabled: false,
            expanded: None,
            selected: None,
        }
    }
}

/// A backend under test.
///
/// Implementations own one headless window and one neutral runtime driven by
/// the backend's real scheduling hooks. Cases never flush the runtime
/// themselves: [`Harness::settle`] only runs what the backend scheduled.
pub trait Harness: Sized {
    /// The portable backend under test.
    type Backend: Backend;

    /// Backend name used in failure messages.
    const NAME: &'static str;

    /// Creates an empty window and runtime.
    fn new() -> Self;

    /// The root reactive context of the harness runtime.
    fn cx(&self) -> Cx;

    /// Mounts `build` through the backend's own mount path and settles.
    fn mount(&mut self, build: impl FnMut(&mut Setup<Self::Backend>) -> ViewOf<Self> + 'static);

    /// Removes the mounted tree the way the backend unmounts a view.
    fn unmount(&mut self);

    /// Runs scheduled flushes, ready tasks and layout until idle.
    fn settle(&mut self);

    /// Every text run the renderer presents right now.
    fn texts(&mut self) -> Vec<String>;

    /// Forgets previously observed live paints.
    fn mark(&mut self);

    /// Whether the live window presented `text` since the last [`Harness::mark`].
    ///
    /// [`Harness::texts`] may repaint from scratch, which would hide a missed
    /// invalidation; this reads only what the mounted window drew by itself.
    fn presented_since_mark(&mut self, text: &str) -> bool;

    /// Boxes painted with `color` as background, ordered top to bottom, then
    /// left to right.
    fn boxes(&mut self, color: Color) -> Vec<Painted>;

    /// Primary-button click at a logical position, then settle.
    fn click_at(&mut self, x: f32, y: f32, modifiers: Modifiers);

    /// Secondary-button click at a logical position, then settle.
    fn secondary_click_at(&mut self, x: f32, y: f32);

    /// Presses the primary button at a logical position, then settle.
    fn pointer_down(&mut self, x: f32, y: f32);

    /// Releases the primary button at a logical position, then settle.
    fn pointer_up(&mut self, x: f32, y: f32);

    /// Key-down delivered to whatever holds focus, then settle.
    fn key_down(&mut self, key: Key, modifiers: Modifiers, repeat: bool);

    /// Key-up delivered to whatever holds focus, then settle.
    fn key_up(&mut self, key: Key, modifiers: Modifiers);

    /// Moves the pointer to a logical position with no button held, then
    /// settle.
    fn move_pointer(&mut self, x: f32, y: f32);

    /// Types `text` into whatever holds focus the way a keyboard does, then
    /// settle.
    fn type_text(&mut self, text: &str);

    /// The accessibility tree, or `None` when the backend cannot expose one
    /// headlessly.
    fn accessibility(&mut self) -> Option<Vec<Accessible>>;

    /// Skipped items recorded in inspection metadata, or `None` when the
    /// backend keeps no such record for this lowering.
    fn omissions(&mut self) -> Option<Vec<UnsupportedOperation>>;

    /// Installs the neutral theme through the backend's theme adapter. Called
    /// before [`Harness::mount`].
    fn install_theme(&mut self, dark: bool);

    /// Switches the installed theme through the backend's theme adapter.
    fn set_theme(&mut self, dark: bool);

    /// A backend-native text view for the `<native>` escape hatch.
    fn native_text(text: &'static str) -> <Self::Backend as Backend>::NativeView;

    /// Utilities from the unsupported-item probe this backend is expected to
    /// skip.
    fn skipped_utilities() -> &'static [&'static str];
}

/// Extra observations shared by every harness.
pub trait HarnessExt: Harness {
    /// Boxes painted with a theme role of the default (light) theme.
    fn marked(&mut self, role: ThemeColor) -> Vec<Painted> {
        self.boxes(rake_theme::Theme::light().color(role))
    }

    /// Clicks the centre of the `index`th box marked with `role`.
    fn click_marked(&mut self, role: ThemeColor, index: usize) -> Result<(), String> {
        let boxes = self.marked(role);
        let found = boxes.len();

        let Some(painted) = boxes.get(index).copied() else {
            return Err(format!(
                "no clickable box {index} marked {}; painted {found}",
                role.name()
            ));
        };

        let (x, y) = painted.center();

        self.click_at(x, y, Modifiers::default());

        Ok(())
    }

    /// Moves the pointer off the content, so nothing keeps a hover style.
    fn rest_pointer(&mut self) {
        self.move_pointer(795., 595.);
    }

    /// Whether `text` is presented right now.
    fn has_text(&mut self, text: &str) -> bool {
        self.texts().iter().any(|present| present == text)
    }

    /// Sends a key press without modifiers.
    fn press(&mut self, key: Key) {
        self.key_down(key.clone(), Modifiers::default(), false);
        self.key_up(key, Modifiers::default());
    }
}

impl<H: Harness> HarnessExt for H {}

/// What a case returns: `Err` describes the first violated expectation.
pub type Outcome = Result<(), String>;

/// A documented difference between one backend and the contract.
#[derive(Clone, Copy, Debug)]
pub struct KnownGap {
    /// Case function name.
    pub case: &'static str,
    /// Substring of the case's failure message that proves the gap is the one
    /// documented here and not an unrelated failure.
    pub symptom: &'static str,
    /// Why the backend differs.
    pub reason: &'static str,
}

/// Runs one case on a fresh harness and checks it against the gap list.
///
/// # Panics
/// Panics when the case fails without a documented gap, fails with a different
/// symptom than documented, or passes although a gap is documented.
pub fn run_case<H: Harness>(name: &str, case: fn(&mut H) -> Outcome, gaps: &[KnownGap]) {
    let backend = H::NAME;
    let gap = gaps.iter().find(|gap| gap.case == name);
    let mut harness = H::new();
    let outcome = case(&mut harness);

    match (gap, outcome) {
        (None, Ok(())) => {}
        (None, Err(failure)) => panic!("{backend} fails `{name}`: {failure}"),
        (Some(gap), Err(failure)) => {
            assert!(
                failure.contains(gap.symptom),
                "{backend} `{name}` is a known gap ({}) but failed differently: {failure}",
                gap.reason
            );
        }
        (Some(gap), Ok(())) => panic!(
            "{backend} now passes `{name}`; remove its known gap ({})",
            gap.reason
        ),
    }
}

/// Fails the current case when a condition does not hold.
#[macro_export]
macro_rules! ensure {
    ($condition:expr, $($message:tt)+) => {
        if !$condition {
            return ::core::result::Result::Err(::std::format!($($message)+));
        }
    };
}

/// Fails the current case when two values differ.
#[macro_export]
macro_rules! ensure_eq {
    ($actual:expr, $expected:expr, $($message:tt)+) => {{
        let actual = $actual;
        let expected = $expected;

        if actual != expected {
            return ::core::result::Result::Err(::std::format!(
                "{}: expected {:?}, got {:?}",
                ::std::format!($($message)+),
                expected,
                actual
            ));
        }
    }};
}

/// Declares one `#[test]` per conformance case for a harness.
///
/// The case list lives here, so every backend runs every case.
#[macro_export]
macro_rules! conformance_suite {
    ($harness:ty, $gaps:expr) => {
        $crate::conformance_suite!(@cases $harness, $gaps;
            statics::static_primitives_present_text
            statics::semantic_roles_are_exposed
            statics::landmark_roles_are_exposed
            statics::alert_role_is_exposed
            statics::button_accessible_names
            statics::native_embed_renders_between_siblings
            reactivity::bound_text_follows_signals
            reactivity::memo_chain_updates_and_suppresses_equal_values
            reactivity::effects_run_after_memos_in_creation_order
            reactivity::effect_dependencies_follow_branches
            reactivity::writes_in_one_handler_coalesce
            reactivity::explicit_batch_defers_observers
            reactivity::effect_cleanup_runs_before_rerun_and_once_on_disposal
            reactivity::unmounting_the_root_disposes_its_owner
            resources::resource_resolves
            resources::changed_inputs_cancel_and_reject_stale_results
            resources::failed_resource_can_retry
            resources::latest_value_is_kept_while_reloading
            resources::disposing_the_owner_cancels_resource_and_task
            keyed::keyed_add_remove_reorder_follows_keys
            keyed::keyed_rows_keep_state_across_reorder
            keyed::removed_keys_dispose_once_and_reinsert_fresh
            keyed::buttons_in_keyed_rows_act_on_their_own_row
            keyed::retained_rows_receive_new_item_data
            keyed::changed_rows_update_and_keep_their_state
            keyed::keyed_rows_follow_the_parent_layout
            keyed::keyed_rows_take_the_parent_gap
            keyed::keyed_loops_take_any_iterator
            conditional::conditional_branches_own_their_state
            conditional::match_arms_and_guards_switch
            conditional::conditional_branch_is_a_direct_layout_child
            events::click_reports_position_modifiers_and_button
            events::secondary_click_is_its_own_event
            events::pointer_down_and_up_report_the_button
            events::pointer_enter_and_leave_follow_the_box
            events::buttons_report_focus_and_blur
            events::keys_bubble_from_a_focused_button
            events::focused_button_activates_from_the_keyboard
            events::first_click_reaches_a_freshly_mounted_component
            controls::roles_names_and_states_are_reported
            controls::states_and_computed_names_follow_signals
            controls::computed_button_labels_follow_signals
            controls::buttons_with_markup_press_from_their_content
            controls::button_markup_is_laid_out_and_named
            controls::disabled_controls_refuse_activation
            controls::disabled_controls_refuse_presses
            controls::tab_and_shift_tab_move_focus
            controls::tab_moves_through_a_text_field
            controls::focus_visible_style_follows_the_keyboard
            controls::hover_and_active_styles_follow_the_pointer
            controls::disabled_style_replaces_hover
            input::input_shows_its_value_and_placeholder
            input::typing_updates_the_signal_and_reports_input
            input::enter_and_blur_report_change_once
            input::input_reports_focus_and_blur
            input::typing_continues_after_the_application_writes
            input::disabled_input_takes_no_edits
            input::input_is_exposed_to_accessibility
            context::context_reaches_components_rows_and_branches
            context::context_reaches_children_passed_as_markup
            style::spacing_and_sizing_lay_out
            style::flex_direction_and_alignment_lay_out
            style::background_border_and_radius_paint
            style::theme_replacement_repaints
            unsupported::unsupported_utilities_warn_once_per_site
            unsupported::capability_queries_choose_a_branch_without_warnings
            unsupported::skipped_items_are_recorded_for_inspection
        );
    };
    (@cases $harness:ty, $gaps:expr; $($module:ident :: $case:ident)+) => {
        $(
            #[test]
            fn $case() {
                $crate::run_case::<$harness>(
                    ::core::stringify!($case),
                    $crate::cases::$module::$case::<$harness>,
                    $gaps,
                );
            }
        )+

        #[test]
        #[should_panic(expected = "duplicate")]
        fn duplicate_keys_are_diagnosed() {
            let mut harness = <$harness as $crate::Harness>::new();

            $crate::cases::keyed::mount_duplicate_keys::<$harness>(&mut harness);
        }

        #[test]
        fn every_known_gap_names_a_case() {
            let cases = [$(::core::stringify!($case)),+];

            for gap in $gaps {
                ::core::assert!(cases.contains(&gap.case), "unknown case `{}`", gap.case);
            }
        }
    };
}
