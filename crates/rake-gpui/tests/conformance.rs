//! Runs the shared portable-backend conformance suite against the GPUI direct
//! lowering.
//!
//! Headless: GPUI's test platform, a recording text system to observe what is
//! shaped, painted quads for boxes, and input dispatched through the window.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use rake_gpui::gpui::{
    self, AnyElement, AppContext as _, Bounds, DevicePixels, Entity, Font, FontId, FontMetrics,
    FontRun, GlyphId, IntoElement as _, KeyDownEvent, KeyUpEvent, Keystroke, LineLayout,
    MouseButton, NoopTextSystem, ParentElement as _, Pixels, PlatformTextSystem, Render,
    RenderGlyphParams, Rgba, Size, Styled as _, TestAppContext, TestDispatcher, TextRenderingMode,
    VisualTestContext, Window, accesskit, div, point, px, size,
};

use rake_gpui::portable::GpuiHooks;
use rake_gpui::portable::theme::{self, ModePreference};
use rake_gpui::portable_direct::{DirectRoot, GpuiAmbient, GpuiDirectBackend};
use rake_reactive::{Cx, Runtime};

use rake_view_conformance::{
    Accessible, Harness, KnownGap, Painted, ViewOf, conformance_suite, widget_suite,
};

use rake_view_core::portable::{Color, Key, Modifiers, Setup, UnsupportedOperation};

/// Strings handed to the shaper, split by which window was drawing.
#[derive(Default)]
struct Shaped {
    /// The mounted window, drawing on its own.
    live: Vec<String>,
    /// A temporary window that paints the tree from scratch.
    snapshot: Option<Vec<String>>,
}

struct RecordingText {
    inner: NoopTextSystem,
    shaped: Arc<Mutex<Shaped>>,
}

impl PlatformTextSystem for RecordingText {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> gpui::Result<()> {
        self.inner.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.inner.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> gpui::Result<FontId> {
        self.inner.font_id(descriptor)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.inner.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> gpui::Result<Bounds<f32>> {
        self.inner.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> gpui::Result<Size<f32>> {
        self.inner.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.inner.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> gpui::Result<Bounds<DevicePixels>> {
        self.inner.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> gpui::Result<(Size<DevicePixels>, Vec<u8>)> {
        self.inner.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let mut shaped = self.shaped.lock().expect("text recorder poisoned");

        match shaped.snapshot.as_mut() {
            Some(snapshot) => snapshot.push(text.to_owned()),
            None => shaped.live.push(text.to_owned()),
        }

        drop(shaped);

        self.inner.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.inner.recommended_rendering_mode(font_id, font_size)
    }
}

/// The window root: the mounted portable tree, if any.
struct Host {
    root: Option<Entity<DirectRoot>>,
}

impl Render for Host {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        div().size_full().children(self.root.clone())
    }
}

struct Gpui {
    app: TestAppContext,
    window: VisualTestContext,
    host: Entity<Host>,
    ambient: GpuiAmbient,
    runtime: Runtime,
    shaped: Arc<Mutex<Shaped>>,
}

fn window_size() -> Size<Pixels> {
    size(px(800.), px(600.))
}

fn mode(dark: bool) -> ModePreference {
    if dark {
        ModePreference::Dark
    } else {
        ModePreference::Light
    }
}

fn gpui_modifiers(modifiers: Modifiers) -> gpui::Modifiers {
    gpui::Modifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
        platform: modifiers.meta,
        function: false,
    }
}

fn keystroke(key: &Key, modifiers: Modifiers) -> Keystroke {
    let plain = !(modifiers.control || modifiers.alt || modifiers.meta);

    let (name, key_char) = match key {
        Key::Tab => ("tab".to_owned(), None),
        Key::Enter => ("enter".to_owned(), None),
        Key::Space => ("space".to_owned(), Some(" ".to_owned())),
        Key::Escape => ("escape".to_owned(), None),
        Key::ArrowLeft => ("left".to_owned(), None),
        Key::PageDown => ("pagedown".to_owned(), None),
        Key::Backspace => ("backspace".to_owned(), None),
        Key::Character(value) => (value.clone(), plain.then(|| value.clone())),
        other => unimplemented!("no case sends {other:?}"),
    };

    Keystroke {
        modifiers: gpui_modifiers(modifiers),
        key: name,
        key_char,
    }
}

fn channel(value: f32) -> u8 {
    // Colour channels are in 0..=1, so the rounded product fits a byte.
    (value * 255.).round() as u8
}

/// Whether a painted colour is the authored one, allowing the HSL round trip.
fn painted_as(painted: gpui::Hsla, color: Color) -> bool {
    let rgba = Rgba::from(painted);

    [
        (channel(rgba.r), color.r),
        (channel(rgba.g), color.g),
        (channel(rgba.b), color.b),
        (channel(rgba.a), color.a),
    ]
    .into_iter()
    .all(|(actual, expected)| actual.abs_diff(expected) <= 1)
}

fn authored(painted: gpui::Hsla, candidates: &[Color]) -> Color {
    candidates
        .iter()
        .copied()
        .find(|color| painted_as(painted, *color))
        .unwrap_or_else(|| {
            let rgba = Rgba::from(painted);

            Color::rgba(
                channel(rgba.r),
                channel(rgba.g),
                channel(rgba.b),
                channel(rgba.a),
            )
        })
}

fn accessible(node: &accesskit::Node) -> Accessible {
    let role = match node.role() {
        accesskit::Role::Button => "button".to_owned(),
        accesskit::Role::CheckBox => "checkbox".to_owned(),
        accesskit::Role::Switch => "switch".to_owned(),
        accesskit::Role::Link => "link".to_owned(),
        accesskit::Role::Heading => "heading".to_owned(),
        accesskit::Role::List => "list".to_owned(),
        accesskit::Role::ListItem => "list-item".to_owned(),
        accesskit::Role::Article => "article".to_owned(),
        accesskit::Role::Group => "group".to_owned(),
        accesskit::Role::TextInput => "textbox".to_owned(),
        accesskit::Role::Tab => "tab".to_owned(),
        accesskit::Role::Navigation => "navigation".to_owned(),
        accesskit::Role::Banner => "banner".to_owned(),
        accesskit::Role::ContentInfo => "contentinfo".to_owned(),
        accesskit::Role::Main => "main".to_owned(),
        accesskit::Role::Complementary => "complementary".to_owned(),
        accesskit::Role::Alert => "alert".to_owned(),
        other => format!("{other:?}"),
    };

    Accessible {
        role,
        name: node.label().unwrap_or_default().to_owned(),
        checked: node
            .toggled()
            .map(|toggled| toggled == accesskit::Toggled::True),
        disabled: node.is_disabled(),
        expanded: node.is_expanded(),
        selected: node.is_selected(),
    }
}

impl Harness for Gpui {
    type Backend = GpuiDirectBackend;

    const NAME: &'static str = "gpui";

    fn new() -> Self {
        let shaped = Arc::new(Mutex::new(Shaped::default()));

        let mut app = TestAppContext::build_with_text_system(
            TestDispatcher::new(0),
            None,
            Arc::new(RecordingText {
                inner: NoopTextSystem::new(),
                shaped: Arc::clone(&shaped),
            }),
        );

        let (ambient, runtime) = app.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (ambient, hooks.runtime())
        });

        let handle = app.open_window(window_size(), |_, _| Host { root: None });
        let host = handle.root(&mut app).expect("window has a root");
        let mut window = VisualTestContext::from_window(handle.into(), &app);

        // GPUI reports focus changes only in the active window.
        window.update(|window, _| window.activate_window());
        app.run_until_parked();

        // The test window starts with the pointer at its origin, on top of
        // whatever is mounted there. Other harnesses start with none.
        window.simulate_mouse_move(point(px(795.), px(595.)), None, gpui::Modifiers::default());

        Self {
            app,
            window,
            host,
            ambient,
            runtime,
            shaped,
        }
    }

    fn cx(&self) -> Cx {
        self.runtime.root_cx()
    }

    // Mounts the way a leaf application does: a `DirectRoot` entity on the
    // runtime's root context.
    fn mount(
        &mut self,
        build: impl FnMut(&mut Setup<GpuiDirectBackend>) -> ViewOf<Self> + 'static,
    ) {
        let ncx = self.cx();
        let ambient = self.ambient.clone();
        let root = self.app.new(|_| DirectRoot::new(ncx, ambient, build));

        self.host.update(&mut self.app, |host, cx| {
            host.root = Some(root);
            cx.notify();
        });
        self.settle();
    }

    fn unmount(&mut self) {
        self.host.update(&mut self.app, |host, cx| {
            host.root = None;
            cx.notify();
        });
        self.settle();
    }

    fn settle(&mut self) {
        self.app.run_until_parked();
    }

    fn texts(&mut self) -> Vec<String> {
        self.settle();
        self.shaped.lock().expect("text recorder poisoned").snapshot = Some(Vec::new());

        // A fresh window has an empty line cache, so it shapes every string
        // the tree presents right now.
        let root = self.host.read_with(&self.app, |host, _| host.root.clone());
        let snapshot = self.app.open_window(window_size(), |_, _| Host { root });

        self.settle();

        let texts = self
            .shaped
            .lock()
            .expect("text recorder poisoned")
            .snapshot
            .take()
            .unwrap_or_default();

        snapshot
            .update(&mut self.app, |_, window, _| window.remove_window())
            .expect("snapshot window is open");
        self.settle();

        texts
    }

    fn mark(&mut self) {
        self.shaped
            .lock()
            .expect("text recorder poisoned")
            .live
            .clear();
    }

    fn presented_since_mark(&mut self, text: &str) -> bool {
        self.shaped
            .lock()
            .expect("text recorder poisoned")
            .live
            .iter()
            .any(|shaped| shaped == text)
    }

    fn boxes(&mut self, color: Color) -> Vec<Painted> {
        let (quads, scale) = self
            .window
            .update(|window, _| (window.painted_quads(), window.scale_factor()));

        // The only border colour a case authors.
        let borders =
            [rake_theme::Theme::light().color(rake_view_core::portable::ThemeColor::Danger)];

        let mut boxes = quads
            .iter()
            .filter(|quad| {
                quad.background
                    .as_solid()
                    .is_some_and(|fill| fill.a > 0. && painted_as(fill, color))
            })
            .map(|quad| {
                // GPUI paints a border as a second quad over the same bounds.
                let border = quads
                    .iter()
                    .find(|other| other.bounds == quad.bounds && other.border_widths.top.0 > 0.);

                Painted {
                    x: quad.bounds.origin.x.0 / scale,
                    y: quad.bounds.origin.y.0 / scale,
                    width: quad.bounds.size.width.0 / scale,
                    height: quad.bounds.size.height.0 / scale,
                    radius: quad.corner_radii.top_left.0 / scale,
                    border_width: border.map_or(0., |border| border.border_widths.top.0 / scale),
                    border_color: border.map(|border| authored(border.border_color, &borders)),
                }
            })
            .collect::<Vec<_>>();

        boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));

        boxes
    }

    // A real pointer moves to where it presses, and GPUI tracks hover by those
    // moves alone.
    fn click_at(&mut self, x: f32, y: f32, modifiers: Modifiers) {
        self.move_pointer(x, y);
        self.window
            .simulate_click(point(px(x), px(y)), gpui_modifiers(modifiers));
        self.settle();
    }

    fn secondary_click_at(&mut self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        let modifiers = gpui::Modifiers::default();

        self.move_pointer(x, y);
        self.window
            .simulate_mouse_down(position, MouseButton::Right, modifiers);
        self.window
            .simulate_mouse_up(position, MouseButton::Right, modifiers);
        self.settle();
    }

    fn pointer_down(&mut self, x: f32, y: f32) {
        self.window.simulate_mouse_down(
            point(px(x), px(y)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        self.settle();
    }

    fn pointer_up(&mut self, x: f32, y: f32) {
        self.window.simulate_mouse_up(
            point(px(x), px(y)),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        self.settle();
    }

    fn key_down(&mut self, key: Key, modifiers: Modifiers, repeat: bool) {
        self.window.simulate_event(KeyDownEvent {
            keystroke: keystroke(&key, modifiers),
            is_held: repeat,
            prefer_character_input: false,
        });
        self.settle();
    }

    fn key_up(&mut self, key: Key, modifiers: Modifiers) {
        self.window.simulate_event(KeyUpEvent {
            keystroke: keystroke(&key, modifiers),
        });
        self.settle();
    }

    fn move_pointer(&mut self, x: f32, y: f32) {
        self.window.simulate_mouse_move(
            point(px(x), px(y)),
            None::<MouseButton>,
            gpui::Modifiers::default(),
        );
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        self.window.simulate_input(text);
        self.settle();
    }

    // GPUI's test platform never activates accessibility, so no tree is built.
    // The nodes are read from the elements of one draw instead.
    fn accessibility(&mut self) -> Option<Vec<Accessible>> {
        self.settle();
        self.ambient.start_accessibility_log();
        self.window.update(|window, app| {
            window.refresh();
            window.draw(app).clear(app);
        });

        Some(
            self.ambient
                .take_accessibility_log()
                .iter()
                .map(accessible)
                .collect(),
        )
    }

    fn omissions(&mut self) -> Option<Vec<UnsupportedOperation>> {
        None
    }

    fn install_theme(&mut self, dark: bool) {
        let runtime = self.runtime.clone();

        self.window.update(|window, app| {
            theme::install(app, window, runtime, mode(dark));
        });
    }

    fn set_theme(&mut self, dark: bool) {
        assert!(
            self.app.update(|app| theme::set_mode(app, mode(dark))),
            "theme is installed"
        );
        self.settle();
    }

    fn native_text(text: &'static str) -> AnyElement {
        div().child(text).into_any_element()
    }

    fn skipped_utilities() -> &'static [&'static str] {
        &["shadow-md", "shadow-sm"]
    }
}

const GAPS: &[KnownGap] = &[
    KnownGap {
        case: "unmounting_the_root_disposes_its_owner",
        symptom: "unmount cleanup runs exactly once",
        reason: "dropping a DirectRoot does not dispose the owner it was given",
    },
    KnownGap {
        case: "context_reaches_children_passed_as_markup",
        symptom: "slot=none",
        reason: "children are built eagerly under the caller's owner (all backends)",
    },
    KnownGap {
        case: "skipped_items_are_recorded_for_inspection",
        symptom: "inspection keeps no record of skipped items",
        reason: "the direct lowering records no inspection omissions",
    },
];

conformance_suite!(Gpui, GAPS);

widget_suite!(Gpui, &[]);

portable_matrix::matrix_suite!(Gpui);

#[test]
fn a_custom_palette_follows_the_mode() {
    let mut harness = Gpui::new();

    harness.install_theme(false);

    let mut dark = theme::Theme::dark();

    dark.colors.accent = Color::rgb(1, 2, 3);

    let palette = theme::Palette {
        dark,
        ..theme::Palette::default()
    };

    let cx = harness.cx();

    let accent = |harness: &mut Gpui| {
        harness.settle();

        rake_theme::resolve(&cx).colors.accent
    };

    assert!(
        harness
            .app
            .update(|app| theme::set_palette(app, palette.clone()))
    );
    assert_eq!(accent(&mut harness), theme::Theme::light().colors.accent);

    harness.set_theme(true);
    assert_eq!(accent(&mut harness), Color::rgb(1, 2, 3));

    harness.set_theme(false);
    assert_eq!(accent(&mut harness), theme::Theme::light().colors.accent);
}
