//! Runs the shared portable-backend conformance suite against zgx.
//!
//! Headless: a windowless `Ui`, the neutral runtime on the real `ZgxHooks`
//! over a locally ticked executor, and input delivered to the document.

use rake_reactive::{Cx, Runtime};
use rake_view_conformance::{
    Accessible, Harness, KnownGap, Painted, ViewOf, conformance_suite, widget_suite,
};
use rake_view_core::portable::{Color, Key, Modifiers, Setup, UnsupportedOperation};
use rake_zgx::portable::theme::{self, ModePreference};
use rake_zgx::portable::{ZgxBackend, ZgxHooks, mount};
use rake_zgx::zgx::compose::{self, View, ViewHandle};
use rake_zgx::zgx::input::{InputEvent, Key as ZgxKey, Modifiers as ZgxModifiers, PointerButton};
use rake_zgx::zgx::reactive::Runtime as ZgxRuntime;
use rake_zgx::zgx::scene::{NodeId, NodeKind};
use rake_zgx::zgx::semantics::Role;
use rake_zgx::zgx::task::LocalExecutor;
use rake_zgx::zgx::widgets::Ui;

struct Zgx {
    zgx: ZgxRuntime,
    ui: Ui,
    executor: LocalExecutor,
    runtime: Runtime,
    handle: Option<ViewHandle>,
    theme: Option<theme::Selection>,
}

impl Zgx {
    /// Every node of the retained scene, parents before children.
    fn nodes(&self) -> Vec<NodeId> {
        let scene = self.ui.scene.borrow();
        let mut nodes = Vec::new();
        let mut stack = vec![scene.root()];

        while let Some(node) = stack.pop() {
            nodes.push(node);
            stack.extend(scene.children(node).iter().rev().copied());
        }

        nodes
    }

    fn dispatch(&mut self, event: InputEvent, modifiers: Modifiers) {
        self.ui
            .dispatch_with_modifiers(event, zgx_modifiers(modifiers));
        self.settle();
    }

    fn pointer(&mut self, x: f32, y: f32, button: PointerButton, modifiers: Modifiers) {
        self.dispatch(InputEvent::PointerDown { x, y, button }, modifiers);
        self.dispatch(InputEvent::PointerUp { x, y, button }, modifiers);
    }
}

fn zgx_modifiers(modifiers: Modifiers) -> ZgxModifiers {
    ZgxModifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
        meta: modifiers.meta,
    }
}

fn zgx_key(key: &Key) -> ZgxKey {
    match key {
        Key::Tab => ZgxKey::Tab,
        Key::Enter => ZgxKey::Enter,
        Key::Space => ZgxKey::Space,
        Key::Escape => ZgxKey::Escape,
        Key::Backspace => ZgxKey::Backspace,
        Key::ArrowLeft => ZgxKey::ArrowLeft,
        Key::PageDown => ZgxKey::PageDown,
        Key::Character(value) => ZgxKey::Character(value.clone()),
        other => unimplemented!("no case sends {other:?}"),
    }
}

fn mode(dark: bool) -> ModePreference {
    if dark {
        ModePreference::Dark
    } else {
        ModePreference::Light
    }
}

impl Harness for Zgx {
    type Backend = ZgxBackend;

    const NAME: &'static str = "zgx";

    fn new() -> Self {
        let zgx = ZgxRuntime::new();
        let ui = Ui::with_runtime(zgx.clone(), 800., 600.);
        let executor = LocalExecutor::new();
        let runtime = ZgxHooks::headless(&executor).runtime();

        Self {
            zgx,
            ui,
            executor,
            runtime,
            handle: None,
            theme: None,
        }
    }

    fn cx(&self) -> Cx {
        self.runtime.root_cx()
    }

    fn mount(&mut self, build: impl FnMut(&mut Setup<ZgxBackend>) -> ViewOf<Self> + 'static) {
        let view = mount::<ZgxBackend>(&self.runtime, self.zgx.clone(), build);

        self.handle = Some(self.ui.mount(view));
        self.settle();
    }

    fn unmount(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.unmount();
        }

        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..64 {
            self.executor.tick();
            self.zgx.flush();
            self.ui.prepare_frame();

            if !self.executor.has_ready() {
                return;
            }
        }

        panic!("the zgx harness did not become idle");
    }

    fn texts(&mut self) -> Vec<String> {
        let nodes = self.nodes();
        let scene = self.ui.scene.borrow();

        nodes
            .into_iter()
            .filter_map(|node| match scene.kind(node) {
                NodeKind::Text { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect()
    }

    // The scene is retained and only changes when zgx applies a reactive
    // write, so what it holds is what the window draws.
    fn mark(&mut self) {}

    fn presented_since_mark(&mut self, text: &str) -> bool {
        self.texts().iter().any(|present| present == text)
    }

    fn boxes(&mut self, color: Color) -> Vec<Painted> {
        let nodes = self.nodes();
        let scene = self.ui.scene.borrow();
        let wanted = rake_zgx::zgx::scene::Color(color.r, color.g, color.b, color.a);
        let mut boxes = Vec::new();

        for node in nodes {
            let (fill, radius, border_width, border_color) = match scene.kind(node) {
                NodeKind::Panel { quad, .. } | NodeKind::Quad(quad) => (
                    quad.fill,
                    quad.radius,
                    quad.border_sides().top,
                    quad.has_border().then_some(quad.border_color),
                ),
                NodeKind::Rect(fill) => (*fill, 0., 0., None),
                _ => continue,
            };

            if fill != wanted {
                continue;
            }

            let bounds = scene.bounds(node);

            boxes.push(Painted {
                x: bounds.x,
                y: bounds.y,
                width: bounds.width,
                height: bounds.height,
                radius,
                border_width,
                border_color: border_color
                    .map(|color| Color::rgba(color.0, color.1, color.2, color.3)),
            });
        }

        boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));

        boxes
    }

    fn click_at(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        self.pointer(x, y, PointerButton::Primary, modifiers);
    }

    fn secondary_click_at(&mut self, x: f32, y: f32) {
        self.pointer(x, y, PointerButton::Secondary, Modifiers::default());
    }

    fn pointer_down(&mut self, x: f32, y: f32) {
        let button = PointerButton::Primary;

        self.dispatch(
            InputEvent::PointerDown { x, y, button },
            Modifiers::default(),
        );
    }

    fn pointer_up(&mut self, x: f32, y: f32) {
        let button = PointerButton::Primary;

        self.dispatch(InputEvent::PointerUp { x, y, button }, Modifiers::default());
    }

    fn key_down(&mut self, key: Key, modifiers: Modifiers, repeat: bool) {
        self.dispatch(
            InputEvent::KeyDown {
                key: zgx_key(&key),
                modifiers: zgx_modifiers(modifiers),
                repeat,
            },
            modifiers,
        );
    }

    fn key_up(&mut self, key: Key, modifiers: Modifiers) {
        self.dispatch(
            InputEvent::KeyUp {
                key: zgx_key(&key),
                modifiers: zgx_modifiers(modifiers),
            },
            modifiers,
        );
    }

    fn move_pointer(&mut self, x: f32, y: f32) {
        self.dispatch(InputEvent::PointerMove { x, y }, Modifiers::default());
    }

    fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            let key = ZgxKey::Character(character.to_string());
            let modifiers = ZgxModifiers::default();

            self.dispatch(
                InputEvent::KeyDown {
                    key: key.clone(),
                    modifiers,
                    repeat: false,
                },
                Modifiers::default(),
            );
            self.dispatch(
                InputEvent::Text(character.to_string()),
                Modifiers::default(),
            );
            self.dispatch(InputEvent::KeyUp { key, modifiers }, Modifiers::default());
        }
    }

    fn accessibility(&mut self) -> Option<Vec<Accessible>> {
        let semantics = self.ui.semantics.borrow();

        Some(
            semantics
                .iter()
                .map(|(_, node)| Accessible {
                    role: match node.role {
                        Role::Button => "button".to_owned(),
                        Role::CheckBox => "checkbox".to_owned(),
                        Role::Switch => "switch".to_owned(),
                        Role::Link => "link".to_owned(),
                        Role::Group => "group".to_owned(),
                        Role::TextInput => "textbox".to_owned(),
                        Role::Tab => "tab".to_owned(),
                        Role::Heading => "heading".to_owned(),
                        Role::Article => "article".to_owned(),
                        Role::List => "list".to_owned(),
                        Role::ListItem => "list-item".to_owned(),
                        other => format!("{other:?}"),
                    },
                    name: node.label.clone(),
                    checked: node.checked,
                    disabled: node.disabled,
                    expanded: node.expanded,
                    selected: node.selected,
                })
                .collect(),
        )
    }

    fn omissions(&mut self) -> Option<Vec<UnsupportedOperation>> {
        None
    }

    fn install_theme(&mut self, dark: bool) {
        let mut cx = self.cx();

        self.theme = Some(theme::install(&mut cx, &self.zgx, mode(dark)));
    }

    fn set_theme(&mut self, dark: bool) {
        self.theme
            .as_ref()
            .expect("theme is installed")
            .set_mode(mode(dark));
        self.settle();
    }

    fn native_text(text: &'static str) -> View {
        compose::text(text)
    }

    fn skipped_utilities() -> &'static [&'static str] {
        &["shadow-md", "shadow-sm", "overflow-y-scroll"]
    }
}

const GAPS: &[KnownGap] = &[
    KnownGap {
        case: "context_reaches_children_passed_as_markup",
        symptom: "slot=none",
        reason: "children are built eagerly under the caller's owner (all backends)",
    },
    KnownGap {
        case: "keyed_rows_follow_the_parent_layout",
        symptom: "rows ignore the parent's row direction and gap",
        reason: "compose::keyed wraps the rows in its own column container",
    },
    KnownGap {
        case: "skipped_items_are_recorded_for_inspection",
        symptom: "inspection keeps no record of skipped items",
        reason: "zgx has no inspection capability",
    },
];

conformance_suite!(Zgx, GAPS);

widget_suite!(Zgx, &[]);

portable_matrix::matrix_suite!(Zgx);
