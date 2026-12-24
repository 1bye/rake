//! Runs the shared portable-backend conformance suite against the record
//! backend.

use rake_record_backend::{Host, Node, NodeKind, RecordBackend, View};
use rake_theme::{Mode, Theme};

use rake_view_conformance::{
    Accessible, Harness, KnownGap, Painted, ViewOf, conformance_suite, widget_suite,
};

use rake_view_core::portable::{
    Color, Cx, Key, KeyEvent, KeyEventKind, Modifiers, PointerButton, Role, Setup, Signal,
    UnsupportedOperation,
};

struct Record {
    host: Host,
    theme: Option<Signal<Theme>>,
}

fn theme(dark: bool) -> Theme {
    Theme::for_mode(if dark { Mode::Dark } else { Mode::Light })
}

impl Record {
    fn key(&mut self, kind: KeyEventKind, key: Key, modifiers: Modifiers, repeat: bool) {
        let text = match &key {
            Key::Character(value) => Some(value.clone()),
            _ => None,
        };

        self.host.key(KeyEvent {
            kind,
            key,
            modifiers,
            text,
            repeat,
        });
    }
}

impl Harness for Record {
    type Backend = RecordBackend;

    const NAME: &'static str = "record";

    fn new() -> Self {
        Self {
            host: Host::new(800., 600.),
            theme: None,
        }
    }

    fn cx(&self) -> Cx {
        self.host.cx()
    }

    fn mount(&mut self, build: impl FnMut(&mut Setup<RecordBackend>) -> ViewOf<Self> + 'static) {
        self.host.mount(build);
    }

    fn unmount(&mut self) {
        self.host.unmount();
    }

    fn settle(&mut self) {
        self.host.settle();
    }

    fn texts(&mut self) -> Vec<String> {
        self.host
            .painted()
            .iter()
            .filter_map(|painted| painted.text.clone())
            .collect()
    }

    fn mark(&mut self) {
        self.host.mark();
    }

    fn presented_since_mark(&mut self, text: &str) -> bool {
        self.host.presented_since_mark(text)
    }

    fn boxes(&mut self, color: Color) -> Vec<Painted> {
        let mut boxes = self
            .host
            .painted()
            .iter()
            .filter(|painted| painted.background == Some(color))
            .map(|painted| Painted {
                x: painted.x,
                y: painted.y,
                width: painted.width,
                height: painted.height,
                radius: painted.radius,
                border_width: painted.border_width,
                border_color: painted.border_color,
            })
            .collect::<Vec<_>>();

        boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));

        boxes
    }

    fn click_at(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        self.host.pointer(x, y, PointerButton::Primary, modifiers);
    }

    fn secondary_click_at(&mut self, x: f32, y: f32) {
        self.host
            .pointer(x, y, PointerButton::Secondary, Modifiers::default());
    }

    fn pointer_down(&mut self, x: f32, y: f32) {
        self.host
            .pointer_down(x, y, PointerButton::Primary, Modifiers::default());
    }

    fn pointer_up(&mut self, x: f32, y: f32) {
        self.host
            .pointer_up(x, y, PointerButton::Primary, Modifiers::default());
    }

    fn key_down(&mut self, key: Key, modifiers: Modifiers, repeat: bool) {
        self.key(KeyEventKind::Down, key, modifiers, repeat);
    }

    fn key_up(&mut self, key: Key, modifiers: Modifiers) {
        self.key(KeyEventKind::Up, key, modifiers, false);
    }

    fn move_pointer(&mut self, x: f32, y: f32) {
        self.host.move_pointer(x, y);
    }

    fn type_text(&mut self, text: &str) {
        self.host.type_text(text);
    }

    fn accessibility(&mut self) -> Option<Vec<Accessible>> {
        Some(
            self.host
                .painted()
                .iter()
                .filter_map(|painted| painted.node.upgrade())
                .filter_map(|node| {
                    let NodeKind::Element(_) = node.kind else {
                        return None;
                    };

                    let values = node.values();
                    let name = node.name().unwrap_or_default();

                    // A plain container says nothing.
                    if node.role.is_none() && name.is_empty() && values == Default::default() {
                        return None;
                    }

                    let role = match node.role {
                        Some(Role::ListItem) => "list-item",
                        Some(role) => role.name(),
                        None => "group",
                    };

                    Some(Accessible {
                        role: role.to_owned(),
                        name,
                        checked: values.checked,
                        disabled: values.disabled == Some(true),
                        expanded: values.expanded,
                        selected: values.selected,
                    })
                })
                .collect(),
        )
    }

    fn omissions(&mut self) -> Option<Vec<UnsupportedOperation>> {
        Some(self.host.omissions())
    }

    fn install_theme(&mut self, dark: bool) {
        let mut cx = self.cx();

        self.theme = Some(rake_theme::install(&mut cx, theme(dark)));
    }

    fn set_theme(&mut self, dark: bool) {
        let cx = self.cx();

        self.theme
            .expect("theme is installed")
            .set_if_changed(&cx, theme(dark));
        self.settle();
    }

    fn native_text(text: &'static str) -> View {
        Node::text_view(text)
    }

    fn skipped_utilities() -> &'static [&'static str] {
        &["shadow-md", "shadow-sm", "overflow-y-scroll"]
    }
}

const GAPS: &[KnownGap] = &[KnownGap {
    case: "context_reaches_children_passed_as_markup",
    symptom: "slot=none",
    reason: "children are built eagerly under the caller's owner (all backends)",
}];

conformance_suite!(Record, GAPS);

widget_suite!(Record, &[]);

portable_matrix::matrix_suite!(Record);
