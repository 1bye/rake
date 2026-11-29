use rake_zgx::zgx::{compose::View, scene::NodeKind, widgets::Ui};
use rake_zgx::{ZgxComponent, view};

#[test]
fn signal_text_updates_after_mount() {
    let mut ui = Ui::new(300., 200.);
    let message = ui.signal(String::from("before"));
    let shown = message.clone();
    let handle = ui.mount(view!(
        <div id="root">{shown.get()}</div>
    ));

    ui.prepare_frame();
    assert_eq!(text_of_first_child(&ui, handle.node()), "before");

    message.set(String::from("after"));
    ui.prepare_frame();
    assert_eq!(text_of_first_child(&ui, handle.node()), "after");
}

fn text_of_first_child(ui: &Ui, node: rake_zgx::zgx::scene::NodeId) -> String {
    let scene = ui.scene.borrow();
    let child = scene.children(node)[0];
    match scene.kind(child) {
        NodeKind::Text { text, .. } => text.to_string(),
        other => panic!("expected text child, got {other:?}"),
    }
}

#[test]
fn keyed_reorder_retains_row_node_identity() {
    let mut ui = Ui::new(300., 200.);
    let rows = ui.signal(vec![(1_u32, "alpha"), (2, "beta")]);
    let rows_in_view = rows.clone();
    let handle = ui.mount(view!(
        <div>
            for row in rows_in_view.get() {
                <div id={row.0}>{row.1}</div>
            }
        </div>
    ));

    ui.prepare_frame();
    let first = handle.find("1").expect("row one mounted");
    let second = handle.find("2").expect("row two mounted");

    rows.set(vec![(2, "beta"), (1, "alpha")]);
    ui.prepare_frame();

    assert_eq!(handle.find("1"), Some(first));
    assert_eq!(handle.find("2"), Some(second));
}

struct Rows {
    children: Vec<View>,
}

impl ZgxComponent for Rows {
    fn into_view(self) -> View {
        rake_zgx::zgx::compose::column().children(self.children)
    }
}

#[test]
fn containers_buttons_conditionals_styles_and_components_compile() {
    let mut ui = Ui::new(300., 200.);
    let clicks = ui.signal(0_u32);
    let clicked = clicks.clone();

    let handle = ui.mount(view!(
        <Rows>
            <h1 class="text-lg font-bold">"Heading"</h1>
            <div class="flex-col items-center justify-between p-4 gap-2 w-full bg-[#123456]">
                <button
                    aria-label="Increment"
                    disabled={false}
                    class="rounded border border-[#ffffff] px-2 py-1 cursor-pointer"
                    on:click={
                        move || {
                            clicked.update(|count| *count += 1);
                        }
                    }
                >
                    "Increment"
                </button>
                if true {
                    <p>"Enabled"</p>
                } else {
                    <p>"Disabled"</p>
                }
            </div>
        </Rows>
    ));

    assert!(handle.is_mounted());
}

#[derive(Clone, PartialEq)]
enum Mode {
    Ready,
    Named(String),
}

#[test]
fn match_patterns_bind_values_in_rebuilt_branches() {
    let mut ui = Ui::new(300., 200.);
    let mode = ui.signal(Mode::Named(String::from("one")));
    let mode_in_view = mode.clone();
    let handle = ui.mount(view!(
        <div>
            match mode_in_view.get() {
                Mode::Ready => {
                    <p>"Ready"</p>
                }
                Mode::Named(name) => {
                    <p>{name}</p>
                }
            }
        </div>
    ));

    assert!(handle.is_mounted());
    mode.set(Mode::Ready);
    ui.prepare_frame();
    assert!(handle.is_mounted());
}
