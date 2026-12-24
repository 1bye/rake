//! Renderer-neutral Rake widgets.
//!
//! This is the portable half of `rake-ui` (RFC
//! `docs/rfcs/renderer-agnostic-views.md`, phase 6). It depends on
//! `rake-view-core` and `rake-theme` only, so a widget written once runs on
//! every [`Backend`](rake::portable::Backend). The GPUI-native widgets stay in
//! `rake-ui`.
//!
//! - [`behavior`]: what a control does, with no view in it.
//! - [`tokens`]: which theme-token utilities each widget paints with.
//! - [`button`], [`text`], [`stack`], [`divider`], [`checkbox`], [`text_input`]
//!   and [`list`]: the widgets, built from portable primitives.
//!
//! # Calling a widget
//!
//! Each widget is a function over a [`Setup`](rake::portable::Setup). Portable
//! `view!` markup cannot splice an already built view, so every widget except
//! the generic list is also a component tag ([`Button`], [`Text`], [`Stack`],
//! [`Divider`], [`Checkbox`], [`TextInput`]). Importing a tag also needs its generated
//! `…Props` type in scope.
//!
//! # Identity
//!
//! Stateful widgets take an `id`. It must be unique among the widget's
//! siblings and stable across renders, never a position in a loop.
//!
//! # Accessibility contract
//!
//! - A control takes focus, Tab reaches it, and the keyboard activates it.
//!   Widgets add no key handlers of their own, so a key never activates twice.
//!   A text field is the backend's own.
//! - A control has the role of what it is, button or checkbox, and reports its
//!   `checked` and `disabled` states rather than spelling them in its name.
//! - A control always has an accessible name. An icon-only button cannot be
//!   built without one, and added context keeps the visible words.
//! - A disabled control keeps its place and name, is skipped by Tab, never
//!   calls its handler and paints muted.
//!
//! How much of this reaches assistive technology depends on the backend; see
//! the phase 6 status section of the RFC.

pub mod behavior;
pub mod button;
pub mod checkbox;
pub mod divider;
pub mod list;
pub mod stack;
pub mod text;
pub mod text_input;
pub mod tokens;

pub use behavior::{Action, Change, Flag};
pub use button::{Button, ButtonOptions, ButtonProps, ButtonVariant, button};
pub use checkbox::{Checkbox, CheckboxOptions, CheckboxProps, checkbox};
pub use divider::{Divider, DividerProps, Orientation, divider};
pub use list::{ListOptions, list};
pub use stack::{Axis, Stack, StackOptions, StackProps, Surface, stack};
pub use text::{Text, TextOptions, TextProps, TextRole, Tone, text};
pub use text_input::{TextInput, TextInputOptions, TextInputProps, text_input};

pub use rake_theme::SpacingStep;
