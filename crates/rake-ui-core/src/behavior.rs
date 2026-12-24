//! Control behaviour: handlers, disabled state and value changes.
//!
//! Nothing here builds a view, so a backend-native widget can follow the same
//! rules as the portable ones.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use rake::portable::{Bound, Cx, Memo, Signal};

/// A shared activation handler.
type SharedAction = Rc<RefCell<dyn FnMut(&mut Cx)>>;

/// A shared handler for a changed value.
type SharedChange<T> = Rc<RefCell<dyn FnMut(T, &mut Cx)>>;

/// What a control does when it is activated.
///
/// Clones share one handler, so widget options can be cloned per render.
#[derive(Clone)]
pub struct Action(SharedAction);

impl Action {
    /// Wraps a handler.
    pub fn new(handler: impl FnMut(&mut Cx) + 'static) -> Self {
        Self(Rc::new(RefCell::new(handler)))
    }
}

impl fmt::Debug for Action {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Action")
    }
}

/// What a control reports when the user changes its value.
#[derive(Clone)]
pub struct Change<T>(SharedChange<T>);

impl<T> Change<T> {
    /// Wraps a handler for the new value.
    pub fn new(handler: impl FnMut(T, &mut Cx) + 'static) -> Self {
        Self(Rc::new(RefCell::new(handler)))
    }

    /// Reports `value` to the handler.
    pub(crate) fn report(&self, value: T, cx: &mut Cx) {
        (self.0.borrow_mut())(value, cx);
    }
}

impl<T> fmt::Debug for Change<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Change")
    }
}

/// A boolean widget input that is fixed or follows reactive state.
#[derive(Clone, Copy)]
pub enum Flag {
    /// A value that does not change while the widget is mounted.
    Fixed(bool),
    /// Follows a signal.
    Signal(Signal<bool>),
    /// Follows a memo.
    Memo(Memo<bool>),
}

impl Flag {
    /// The current value.
    pub fn get(self, cx: &Cx) -> bool {
        match self {
            Self::Fixed(value) => value,
            Self::Signal(signal) => signal.get(cx),
            Self::Memo(memo) => memo.get(cx),
        }
    }
}

impl Flag {
    /// The flag as an element state, `None` when it can never be `true`.
    pub(crate) fn state(self) -> Option<Bound<bool>> {
        match self {
            Self::Fixed(false) => None,
            Self::Fixed(true) => Some(Bound::Fixed(true)),
            Self::Signal(_) | Self::Memo(_) => Some(Bound::computed(move |cx| self.get(cx))),
        }
    }
}

impl fmt::Debug for Flag {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed(value) => value.fmt(formatter),
            Self::Signal(_) => formatter.write_str("Signal"),
            Self::Memo(_) => formatter.write_str("Memo"),
        }
    }
}

impl Default for Flag {
    fn default() -> Self {
        Self::Fixed(false)
    }
}

impl From<bool> for Flag {
    fn from(value: bool) -> Self {
        Self::Fixed(value)
    }
}

impl From<Signal<bool>> for Flag {
    fn from(signal: Signal<bool>) -> Self {
        Self::Signal(signal)
    }
}

impl From<Memo<bool>> for Flag {
    fn from(memo: Memo<bool>) -> Self {
        Self::Memo(memo)
    }
}

/// Activates a control: runs `action` unless the control is disabled.
///
/// The flag is read at activation time, so a control disabled after it was
/// built still refuses. Returns whether the action ran.
pub fn press(disabled: Flag, action: &Action, cx: &mut Cx) -> bool {
    if disabled.get(cx) {
        return false;
    }

    (action.0.borrow_mut())(cx);

    true
}

/// Toggles a checkable control unless it is disabled.
///
/// `checked` is written before `on_change` runs. Returns the new value, or
/// `None` when the control is disabled.
pub fn toggle(
    checked: Signal<bool>,
    disabled: Flag,
    on_change: Option<&Change<bool>>,
    cx: &mut Cx,
) -> Option<bool> {
    if disabled.get(cx) {
        return None;
    }

    let next = !checked.get(cx);

    checked.set(cx, next);

    if let Some(on_change) = on_change {
        (on_change.0.borrow_mut())(next, cx);
    }

    Some(next)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use rake::portable::Runtime;

    use super::*;

    #[test]
    fn a_disabled_control_never_runs_its_handler() {
        let runtime = Runtime::new();
        let mut cx = runtime.root_cx();
        let disabled = cx.signal(true);
        let runs = Rc::new(Cell::new(0));
        let seen = Rc::clone(&runs);
        let action = Action::new(move |_| seen.set(seen.get() + 1));

        assert!(!press(disabled.into(), &action, &mut cx));
        assert_eq!(runs.get(), 0);

        disabled.set(&cx, false);

        assert!(press(disabled.into(), &action, &mut cx));
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn toggle_writes_the_signal_before_reporting_it() {
        let runtime = Runtime::new();
        let mut cx = runtime.root_cx();
        let checked = cx.signal(false);
        let reported = Rc::new(Cell::new(None));
        let seen = Rc::clone(&reported);

        let on_change =
            Change::new(move |next, cx: &mut Cx| seen.set(Some((next, checked.get(cx)))));

        assert_eq!(
            toggle(checked, Flag::Fixed(false), Some(&on_change), &mut cx),
            Some(true)
        );
        assert_eq!(reported.get(), Some((true, true)));

        assert_eq!(
            toggle(checked, Flag::Fixed(true), Some(&on_change), &mut cx),
            None
        );
        assert!(checked.get(&cx), "a disabled toggle keeps the value");
    }
}
