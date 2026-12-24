//! A headless window: scheduling, layout, painting and input.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use futures::FutureExt;
use futures::executor::{LocalPool, LocalSpawner};
use futures::future::{AbortHandle, abortable};
use futures::task::LocalSpawnExt;

use rake_view_core::portable::{
    BackendHooks, ClickEvent, Color, Cx, EventHandlers, FocusEvent, InputEvent, Key, KeyEvent,
    KeyEventKind, LocalBoxFuture, Modifiers, Owner, Point, PointerButton, PointerEvent, Runtime,
    Setup, StyleItem, TaskCancellation, UnsupportedOperation, WeakRuntime, mount_owned,
    warn_unsupported,
};

use taffy::prelude::{AvailableSpace, Dimension, LengthPercentageAuto};
use taffy::{FlexDirection, NodeId, Size, TaffyTree};

use crate::RecordBackend;
use crate::node::{Node, NodeKind, View};
use crate::style::{self, Radius, State};

/// The advance of one character and the height of one line of recorded text.
const GLYPH: (f32, f32) = (8., 16.);

/// What the tree shares with its window: the repaint flag and the skipped
/// items. This is the backend's [`rake_view_core::portable::Backend::Ambient`].
#[derive(Default)]
pub struct Window {
    dirty: Cell<bool>,
    omissions: RefCell<Vec<UnsupportedOperation>>,
}

impl Window {
    pub(crate) fn invalidate(&self) {
        self.dirty.set(true);
    }

    /// Warns once per authored site and records the omission.
    pub(crate) fn skip(&self, item: &StyleItem) {
        let omission = UnsupportedOperation {
            backend: "record".into(),
            item: item.name(),
            location: item.location.clone(),
        };

        warn_unsupported(&omission.backend, &omission.item, &omission.location);

        let mut omissions = self.omissions.borrow_mut();

        if !omissions.contains(&omission) {
            omissions.push(omission);
        }
    }
}

/// Flushes and tasks on an executor the host pumps.
struct Hooks {
    runtime: Rc<OnceCell<WeakRuntime>>,
    scheduled: Rc<Cell<bool>>,
    spawner: LocalSpawner,
}

struct Token(AbortHandle);

impl Drop for Token {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl TaskCancellation for Token {}

impl BackendHooks for Hooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = Rc::clone(&self.runtime);
        let scheduled = Rc::clone(&self.scheduled);

        // Fails only while the host is being torn down, when there is nothing
        // left to flush.
        let _ = self.spawner.spawn_local(async move {
            scheduled.set(false);

            if let Some(runtime) = runtime.get().and_then(WeakRuntime::upgrade) {
                runtime.flush();
            }
        });
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        let (task, handle) = abortable(future);
        let _ = self.spawner.spawn_local(task.map(drop));

        Box::new(Token(handle))
    }
}

/// One painted element or text run, in logical pixels from the window origin.
#[derive(Clone)]
pub struct Painted {
    /// The painted node, while it is still in the tree.
    pub node: Weak<Node>,
    /// Index of the enclosing element in the same frame.
    pub parent: Option<usize>,
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
    /// The text of a text run.
    pub text: Option<String>,
    /// Background colour.
    pub background: Option<Color>,
    /// Border colour.
    pub border_color: Option<Color>,
    /// Width of the top border.
    pub border_width: f32,
    /// Corner radius.
    pub radius: f32,
    /// Colour of the focus ring around the box.
    pub ring: Option<Color>,
}

impl Painted {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// A laid out node and the boxes below it.
struct Boxed {
    id: NodeId,
    node: View,
    resolved: crate::Resolved,
    children: Vec<Boxed>,
}

/// Replaces regions by their children.
fn flatten(view: &View, output: &mut Vec<View>) {
    if view.kind == NodeKind::Region {
        for child in view.children() {
            flatten(&child, output);
        }
    } else {
        output.push(Rc::clone(view));
    }
}

/// What the pointer and the keyboard are on.
#[derive(Clone, Default)]
struct Interaction {
    /// The innermost element under the pointer and those enclosing it.
    hovered: Vec<Weak<Node>>,
    /// The elements each held button was pressed on.
    pressed: Vec<(PointerButton, Vec<Weak<Node>>)>,
    focus: Weak<Node>,
    /// The keyboard moved the focus.
    keyboard: bool,
}

impl Interaction {
    fn state(&self, node: &View) -> State {
        let node_is = |candidate: &Weak<Node>| std::ptr::eq(candidate.as_ptr(), Rc::as_ptr(node));
        let focus = node_is(&self.focus);

        State {
            hover: self.hovered.iter().any(node_is),
            active: self.pressed.iter().any(|(button, path)| {
                *button == PointerButton::Primary && path.iter().any(node_is)
            }),
            focus,
            // A text field shows where typing goes however it was focused.
            focus_visible: focus && (self.keyboard || node.field.is_some()),
            disabled: node.is_disabled(),
        }
    }
}

struct Layout<'a> {
    tree: TaffyTree,
    interaction: &'a Interaction,
    window: &'a Window,
}

impl Layout<'_> {
    fn children(&mut self, views: &[View]) -> Vec<Boxed> {
        let mut boxes = Vec::new();

        for view in views {
            flatten(view, &mut boxes);
        }

        boxes.into_iter().map(|view| self.node(view)).collect()
    }

    fn node(&mut self, node: View) -> Boxed {
        let children = self.children(&node.children());

        let resolved = style::in_state(
            node.resolved.clone(),
            &node.style,
            self.interaction.state(&node),
            self.window,
        );

        let mut style = resolved.layout.clone();

        if node.kind == NodeKind::Text {
            style.min_size = Size {
                width: LengthPercentageAuto::length(node.text().chars().count() as f32 * GLYPH.0),
                height: LengthPercentageAuto::length(GLYPH.1),
            };
        }

        let ids = children.iter().map(|child| child.id).collect::<Vec<_>>();

        let id = self
            .tree
            .new_with_children(style, &ids)
            .expect("a fresh layout tree accepts nodes");

        Boxed {
            id,
            node,
            resolved,
            children,
        }
    }
}

/// A mounted view in a headless window.
pub struct Host {
    pool: LocalPool,
    runtime: Runtime,
    window: Rc<Window>,
    size: (f32, f32),
    root: Option<(View, Owner)>,
    interaction: Interaction,
    frame: Vec<Painted>,
    /// Text painted since the last [`Host::mark`].
    presented: Vec<String>,
}

impl Host {
    /// Creates an empty window of the given logical size.
    pub fn new(width: f32, height: f32) -> Self {
        let pool = LocalPool::new();
        let weak = Rc::new(OnceCell::new());

        let runtime = Runtime::with_hooks(Hooks {
            runtime: Rc::clone(&weak),
            scheduled: Rc::new(Cell::new(false)),
            spawner: pool.spawner(),
        });

        let _ = weak.set(runtime.downgrade());

        Self {
            pool,
            runtime,
            window: Rc::default(),
            size: (width, height),
            root: None,
            interaction: Interaction::default(),
            frame: Vec::new(),
            presented: Vec::new(),
        }
    }

    /// The root reactive context of the window's runtime.
    pub fn cx(&self) -> Cx {
        self.runtime.root_cx()
    }

    /// Mounts `build`, replacing any mounted view, and settles.
    pub fn mount(&mut self, build: impl FnMut(&mut Setup<RecordBackend>) -> View + 'static) {
        self.unmount();
        self.root = Some(mount_owned::<RecordBackend>(
            &self.runtime,
            Rc::clone(&self.window),
            build,
        ));
        self.window.invalidate();
        self.settle();
    }

    /// Drops the mounted view and disposes everything it owns.
    pub fn unmount(&mut self) {
        if let Some((view, owner)) = self.root.take() {
            drop(view);
            owner.dispose(&self.cx());
            self.window.invalidate();
            self.settle();
        }
    }

    /// The root of the mounted tree.
    pub fn root(&self) -> Option<&View> {
        self.root.as_ref().map(|(view, _)| view)
    }

    /// Runs scheduled flushes and ready tasks, repainting until idle.
    pub fn settle(&mut self) {
        loop {
            self.pool.run_until_stalled();

            if !self.window.dirty.replace(false) {
                return;
            }

            self.paint();
        }
    }

    /// The last painted frame, parents before children.
    pub fn painted(&self) -> &[Painted] {
        &self.frame
    }

    /// Forgets the text painted so far.
    pub fn mark(&mut self) {
        self.presented.clear();
    }

    /// Whether the window painted `text` since the last [`Host::mark`].
    pub fn presented_since_mark(&self, text: &str) -> bool {
        self.presented.iter().any(|present| present == text)
    }

    /// Items this window's trees skipped.
    pub fn omissions(&self) -> Vec<UnsupportedOperation> {
        self.window.omissions.borrow().clone()
    }

    fn paint(&mut self) {
        self.frame.clear();

        let Some((root, _)) = &self.root else {
            return;
        };

        let interaction = self.interaction.clone();
        let shared = Rc::clone(&self.window);

        let mut layout = Layout {
            tree: TaffyTree::new(),
            interaction: &interaction,
            window: &shared,
        };

        let children = layout.children(std::slice::from_ref(root));
        let mut tree = layout.tree;
        let ids = children.iter().map(|child| child.id).collect::<Vec<_>>();

        let window = taffy::Style {
            flex_direction: FlexDirection::Column,
            size: Size {
                width: Dimension::length(self.size.0),
                height: Dimension::auto(),
            },
            ..taffy::Style::default()
        };

        let window = tree
            .new_with_children(window, &ids)
            .expect("a fresh layout tree accepts nodes");

        tree.compute_layout(
            window,
            Size {
                width: AvailableSpace::Definite(self.size.0),
                height: AvailableSpace::Definite(self.size.1),
            },
        )
        .expect("the window is part of the tree");

        for child in &children {
            self.record(&tree, child, (0., 0.), None);
        }
    }

    fn record(
        &mut self,
        tree: &TaffyTree,
        boxed: &Boxed,
        origin: (f32, f32),
        parent: Option<usize>,
    ) {
        let node = &boxed.node;
        let resolved = &boxed.resolved;

        if resolved.invisible || resolved.layout.display == taffy::Display::None {
            return;
        }

        let layout = tree.layout(boxed.id).expect("laid out above");
        let (x, y) = (origin.0 + layout.location.x, origin.1 + layout.location.y);
        let cx = self.cx();
        let theme = rake_theme::resolve(node.handler_cx.as_ref().unwrap_or(&cx));
        let text = (node.kind == NodeKind::Text).then(|| node.text());

        if let Some(text) = &text {
            self.presented.push(text.clone());
        }

        let index = self.frame.len();

        self.frame.push(Painted {
            node: Rc::downgrade(node),
            parent,
            x,
            y,
            width: layout.size.width,
            height: layout.size.height,
            text,
            background: resolved.background.map(|paint| paint.resolve(&theme)),
            border_color: resolved.border_color.map(|paint| paint.resolve(&theme)),
            border_width: layout.border.top,
            radius: match resolved.radius {
                Some(Radius::Px(radius)) => radius,
                Some(Radius::Role(role)) => theme.radius(role),
                None => 0.,
            },
            ring: resolved
                .ring
                .then(|| theme.color(rake_view_core::portable::ThemeColor::Focus)),
        });

        for child in &boxed.children {
            self.record(tree, child, (x, y), Some(index));
        }
    }

    /// The painted box at `index` and the elements enclosing it, inner first.
    fn path(&self, mut index: Option<usize>) -> Vec<(usize, View)> {
        let mut path = Vec::new();

        while let Some(current) = index {
            let painted = &self.frame[current];

            if let Some(node) = painted.node.upgrade() {
                path.push((current, node));
            }

            index = painted.parent;
        }

        path
    }

    /// The elements under a position, inner first.
    fn hit(&self, x: f32, y: f32) -> Vec<View> {
        let hit = self
            .frame
            .iter()
            .rposition(|painted| painted.contains(x, y));

        self.path(hit).into_iter().map(|(_, node)| node).collect()
    }

    /// Moves the pointer to a position, reporting the elements it enters and
    /// leaves, then settles.
    pub fn move_pointer(&mut self, x: f32, y: f32) {
        let path = self.hit(x, y);
        let event = pointer_event(x, y, None, Modifiers::default());

        let previous = std::mem::take(&mut self.interaction.hovered);

        for left in previous
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|left| !path.iter().any(|node| Rc::ptr_eq(node, left)))
        {
            report(&left, event, |events| events.on_pointer_leave.as_mut());
        }

        // Entered outer first, as the pointer crosses the boxes.
        for entered in path.iter().rev() {
            let entered_now = !previous
                .iter()
                .any(|hovered| hovered.ptr_eq(&Rc::downgrade(entered)));

            if entered_now {
                report(entered, event, |events| events.on_pointer_enter.as_mut());
            }
        }

        self.interaction.hovered = path.iter().map(Rc::downgrade).collect();
        self.repaint();
    }

    /// Presses a button at a position, moving focus, then settles.
    pub fn pointer_down(&mut self, x: f32, y: f32, button: PointerButton, modifiers: Modifiers) {
        self.move_pointer(x, y);

        let path = self.hit(x, y);
        let event = pointer_event(x, y, Some(button), modifiers);

        for node in path.iter().filter(|node| !node.is_disabled()) {
            report(node, event, |events| events.on_pointer_down.as_mut());
        }

        let focused = path.iter().find(|node| node.is_focusable());

        self.interaction.keyboard = false;
        self.focus_node(focused);

        let pressed = &mut self.interaction.pressed;

        pressed.retain(|(held, _)| *held != button);
        pressed.push((button, path.iter().map(Rc::downgrade).collect()));
        self.repaint();
    }

    /// Releases a button at a position, completing a click on the elements it
    /// was also pressed on, then settles.
    pub fn pointer_up(&mut self, x: f32, y: f32, button: PointerButton, modifiers: Modifiers) {
        let path = self.hit(x, y);
        let event = pointer_event(x, y, Some(button), modifiers);

        for node in path.iter().filter(|node| !node.is_disabled()) {
            report(node, event, |events| events.on_pointer_up.as_mut());
        }

        let pressed = self
            .interaction
            .pressed
            .iter()
            .position(|(held, _)| *held == button)
            .map(|index| self.interaction.pressed.remove(index).1)
            .unwrap_or_default();

        let clicked = |node: &&View| pressed.iter().any(|down| down.ptr_eq(&Rc::downgrade(node)));

        if button == PointerButton::Primary {
            if let Some(node) = path
                .iter()
                .filter(clicked)
                .find(|node| node.events.borrow().on_click.is_some())
            {
                activate(
                    node,
                    ClickEvent {
                        modifiers,
                        position: Point { x, y },
                        button,
                    },
                );
            }
        } else if button == PointerButton::Secondary
            && let Some(node) = path
                .iter()
                .filter(clicked)
                .find(|node| node.events.borrow().on_secondary_click.is_some())
            && !node.is_disabled()
        {
            report(node, event, |events| events.on_secondary_click.as_mut());
        }

        self.repaint();
    }

    /// Presses and releases `button` at a position, then settles.
    pub fn pointer(&mut self, x: f32, y: f32, button: PointerButton, modifiers: Modifiers) {
        self.pointer_down(x, y, button, modifiers);
        self.pointer_up(x, y, button, modifiers);
    }

    fn repaint(&mut self) {
        self.window.invalidate();
        self.settle();
    }

    /// Moves focus, reporting the blur and then the focus.
    fn focus_node(&mut self, next: Option<&View>) {
        let next = next.map_or_else(Weak::new, Rc::downgrade);

        if self.interaction.focus.ptr_eq(&next) {
            return;
        }

        if let Some(previous) = self.interaction.focus.upgrade() {
            commit(&previous);
            focus_change(&previous, |events| events.on_blur.as_mut());
        }

        self.interaction.focus = next;

        if let Some(node) = self.interaction.focus.upgrade() {
            focus_change(&node, |events| events.on_focus.as_mut());
        }
    }

    /// Moves the focus to the next or previous focusable element.
    fn move_focus(&mut self, backwards: bool) {
        let stops = self
            .frame
            .iter()
            .filter_map(|painted| painted.node.upgrade())
            .filter(|node| node.is_focusable())
            .collect::<Vec<_>>();

        if stops.is_empty() {
            return;
        }

        let current = stops
            .iter()
            .position(|node| std::ptr::eq(self.interaction.focus.as_ptr(), Rc::as_ptr(node)));

        let last = stops.len() - 1;

        let next = match (current, backwards) {
            (None, false) => 0,
            (None, true) => last,
            (Some(current), false) => (current + 1) % stops.len(),
            (Some(0), true) => last,
            (Some(current), true) => current - 1,
        };

        self.interaction.keyboard = true;
        self.focus_node(Some(&stops[next]));
    }

    /// Delivers a key to the focused element and its ancestors, then settles.
    /// Enter and Space also activate a focused control, Tab and Shift-Tab move
    /// the focus, and a focused text field is edited by characters and
    /// Backspace, and committed by Enter.
    pub fn key(&mut self, event: KeyEvent) {
        let focused = self
            .frame
            .iter()
            .position(|painted| painted.node.ptr_eq(&self.interaction.focus));

        let path = self.path(focused);

        for (_, node) in &path {
            if node.is_disabled() {
                continue;
            }

            let mut events = node.events.borrow_mut();

            let handler = match event.kind {
                KeyEventKind::Down => events.on_key_down.as_mut(),
                KeyEventKind::Up => events.on_key_up.as_mut(),
            };

            if let (Some(handler), Some(cx)) = (handler, &node.handler_cx) {
                handler(event.clone(), &mut cx.clone());
            }
        }

        let plain = !event.modifiers.control && !event.modifiers.alt && !event.modifiers.meta;

        if event.kind == KeyEventKind::Down && matches!(event.key, Key::Tab) && plain {
            self.move_focus(event.modifiers.shift);
            self.window.invalidate();
        }

        if event.kind == KeyEventKind::Down
            && let Some((index, node)) = path.first()
        {
            if node.field.is_some() {
                edit(node, &event);
            } else if !event.repeat && node.control && matches!(event.key, Key::Enter | Key::Space)
            {
                let painted = &self.frame[*index];

                activate(
                    node,
                    ClickEvent {
                        modifiers: event.modifiers,
                        position: Point {
                            x: painted.x + painted.width / 2.,
                            y: painted.y + painted.height / 2.,
                        },
                        button: PointerButton::Primary,
                    },
                );
            }
        }

        self.settle();
    }

    /// Types characters into the focused element, one key press each.
    pub fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            let key = Key::Character(character.to_string());

            for kind in [KeyEventKind::Down, KeyEventKind::Up] {
                self.key(KeyEvent {
                    kind,
                    key: key.clone(),
                    modifiers: Modifiers::default(),
                    text: Some(character.to_string()),
                    repeat: false,
                });
            }
        }
    }
}

fn pointer_event(
    x: f32,
    y: f32,
    button: Option<PointerButton>,
    modifiers: Modifiers,
) -> PointerEvent {
    PointerEvent {
        modifiers,
        position: Point { x, y },
        button,
    }
}

type PointerHandler = Box<dyn FnMut(PointerEvent, &mut Cx)>;
type FocusHandler = Box<dyn FnMut(FocusEvent, &mut Cx)>;

fn report(
    node: &Node,
    event: PointerEvent,
    handler: impl FnOnce(&mut EventHandlers) -> Option<&mut PointerHandler>,
) {
    if let (Some(handler), Some(cx)) = (handler(&mut node.events.borrow_mut()), &node.handler_cx) {
        handler(event, &mut cx.clone());
    }
}

fn focus_change(
    node: &Node,
    handler: impl FnOnce(&mut EventHandlers) -> Option<&mut FocusHandler>,
) {
    if let (Some(handler), Some(cx)) = (handler(&mut node.events.borrow_mut()), &node.handler_cx) {
        handler(FocusEvent::default(), &mut cx.clone());
    }
}

/// Applies one key to a focused text field.
fn edit(node: &Node, event: &KeyEvent) {
    let (Some(field), Some(cx)) = (&node.field, &node.handler_cx) else {
        return;
    };

    if field.disabled.get() || event.modifiers.control || event.modifiers.meta {
        return;
    }

    let mut text = field.value.get(cx);

    match &event.key {
        Key::Character(character) => text.push_str(character),
        Key::Space => text.push(' '),
        Key::Backspace => {
            text.pop();
        }
        Key::Enter => {
            commit(node);

            return;
        }
        _ => return,
    }

    let Some(input) = field.state.borrow_mut().edit(&text) else {
        return;
    };

    field.value.set_if_changed(cx, input.text.clone());
    input_report(node, input, |events| events.on_input.as_mut());
}

fn commit(node: &Node) {
    let Some(change) = node
        .field
        .as_ref()
        .and_then(|field| field.state.borrow_mut().commit())
    else {
        return;
    };

    input_report(node, change, |events| events.on_change.as_mut());
}

type InputHandler = Box<dyn FnMut(InputEvent, &mut Cx)>;

fn input_report(
    node: &Node,
    event: InputEvent,
    handler: impl FnOnce(&mut EventHandlers) -> Option<&mut InputHandler>,
) {
    if let (Some(handler), Some(cx)) = (handler(&mut node.events.borrow_mut()), &node.handler_cx) {
        handler(event, &mut cx.clone());
    }
}

fn activate(node: &Node, event: ClickEvent) {
    if node.is_disabled() {
        return;
    }

    if let (Some(handler), Some(cx)) =
        (node.events.borrow_mut().on_click.as_mut(), &node.handler_cx)
    {
        handler(event, &mut cx.clone());
    }
}
