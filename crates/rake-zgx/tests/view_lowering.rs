use rake_zgx::ZgxComponent;
use rake_zgx::zgx::{compose::View, scene::NodeKind, widgets::Ui};

#[test]
fn signal_text_updates_after_mount() {
    let mut ui = Ui::new(300., 200.);
    let message = ui.signal(String::from("before"));
    let shown = message.clone();
    let handle = ui.mount(rake::view!(zgx =>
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
fn gpui_hooks_are_skipped_without_naming_gpui_types() {
    let mut ui = Ui::new(300., 200.);

    // `not_a_value` does not exist: the hook value must never be expanded.
    let handle = ui.mount(rake::view!(zgx =>
        <div id="root" gpui:key-context="Editor" gpui:style={not_a_value}>"kept"</div>
    ));

    ui.prepare_frame();
    assert_eq!(text_of_first_child(&ui, handle.node()), "kept");
}

#[test]
fn fraction_utilities_take_that_share_of_the_parent() {
    let mut ui = Ui::new(300., 200.);

    let handle = ui.mount(rake::view!(zgx =>
        <div class="flex-col items-start w-[200px]">
            <div class="w-1/2 h-4" />
            <div class="w-[25%] h-4" />
        </div>
    ));

    ui.prepare_frame();

    let scene = ui.scene.borrow();

    let widths = scene
        .children(handle.node())
        .iter()
        .map(|child| scene.bounds(*child).width)
        .collect::<Vec<_>>();

    assert_eq!(widths, vec![100., 50.]);
}

#[test]
fn keyed_reorder_retains_row_node_identity() {
    let mut ui = Ui::new(300., 200.);
    let rows = ui.signal(vec![(1_u32, "alpha"), (2, "beta")]);
    let rows_in_view = rows.clone();
    let handle = ui.mount(rake::view!(zgx =>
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

#[derive(Clone, PartialEq)]
struct Item {
    id: u32,
    label: &'static str,
}

#[test]
fn keyed_row_with_a_changed_item_updates_its_text() {
    let mut ui = Ui::new(300., 200.);
    let rows = ui.signal(vec![Item {
        id: 1,
        label: "before",
    }]);
    let rows_in_view = rows.clone();
    let handle = ui.mount(rake::view!(zgx =>
        <div>
            for row in rows_in_view.get() {
                <div id={row.id}>{row.label}</div>
            }
        </div>
    ));

    ui.prepare_frame();
    let row = handle.find("1").expect("row mounted");
    assert_eq!(text_of_first_child(&ui, row), "before");

    rows.set(vec![Item {
        id: 1,
        label: "after",
    }]);
    ui.prepare_frame();

    let row = handle.find("1").expect("row still mounted");
    assert_eq!(text_of_first_child(&ui, row), "after");
}

#[test]
fn keyed_rows_with_equal_items_keep_node_identity() {
    let mut ui = Ui::new(300., 200.);
    let item = |id, label| Item { id, label };
    let rows = ui.signal(vec![item(1, "alpha"), item(2, "beta")]);
    let rows_in_view = rows.clone();
    let handle = ui.mount(rake::view!(zgx =>
        <div>
            for row in rows_in_view.get() {
                <div id={row.id}>{row.label}</div>
            }
        </div>
    ));

    ui.prepare_frame();
    let first = handle.find("1").expect("row one mounted");
    let second = handle.find("2").expect("row two mounted");

    // Reordered and extended, with one item changed and one equal.
    rows.set(vec![item(3, "gamma"), item(2, "changed"), item(1, "alpha")]);
    ui.prepare_frame();

    assert_eq!(handle.find("1"), Some(first));
    let changed = handle.find("2").expect("row two still mounted");
    assert_ne!(changed, second);
    assert_eq!(text_of_first_child(&ui, changed), "changed");

    // An equal list leaves every row untouched.
    let third = handle.find("3").expect("row three mounted");
    rows.set(vec![item(3, "gamma"), item(2, "changed"), item(1, "alpha")]);
    ui.prepare_frame();

    assert_eq!(handle.find("1"), Some(first));
    assert_eq!(handle.find("2"), Some(changed));
    assert_eq!(handle.find("3"), Some(third));
}

struct RowView {
    id: String,
    label: String,
}

impl ZgxComponent for RowView {
    fn into_view(self) -> View {
        rake_zgx::zgx::compose::div()
            .id(self.id)
            .child(rake_zgx::zgx::compose::text(self.label))
    }
}

#[test]
fn keyed_component_rows_can_use_cloned_owned_keys() {
    let mut ui = Ui::new(300., 200.);
    let rows = ui.signal(vec![(String::from("row-1"), String::from("alpha"))]);
    let rows_in_view = rows.clone();

    let handle = ui.mount(rake::view!(zgx =>
        <div>
            for row in rows_in_view.get() {
                <RowView id={row.0.clone()} label={row.1} />
            }
        </div>
    ));

    assert!(handle.find("row-1").is_some());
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

    let handle = ui.mount(rake::view!(zgx =>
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

#[test]
fn supported_static_utility_mapping_compiles() {
    let mut ui = Ui::new(300., 200.);

    let handle = ui.mount(rake::view!(zgx =>
        <div
            class="flex-row flex-col flex-wrap items-start items-center items-end items-stretch justify-start justify-center justify-end justify-between justify-around grow grow-0 shrink-0 w-full h-full min-w-0 min-h-0 overflow-hidden overflow-x-hidden overflow-y-hidden relative absolute truncate whitespace-nowrap cursor-pointer select-text text-left text-center text-right font-normal font-medium font-semibold font-bold text-xs text-sm text-base text-lg text-xl text-2xl text-3xl rounded-none rounded-sm rounded rounded-md rounded-lg rounded-xl border-0 border border-1 border-2 opacity-50 opacity-[0.5] text-[#123456] bg-[#12345678] border-[#abc] font-[SF_Pro] w-1/2 h-1/3 w-4 h-[2rem] w-[50%] size-8 min-w-4 max-w-8 min-h-4 max-h-8 p-1 px-2 py-3 pt-4 pr-5 pb-6 pl-7 m-1 mx-2 my-3 mt-4 mr-5 mb-6 ml-7 -mt-1 gap-1 gap-x-2 gap-y-3 top-1 right-2 bottom-3 left-4 basis-8 text-[13px]"
        />
    ));

    assert!(handle.is_mounted());
}

#[test]
fn semantic_elements_text_attributes_and_events_compile() {
    let mut ui = Ui::new(300., 200.);

    let handle = ui.mount(rake::view!(zgx =>
        <article
            class="w-1/2 h-1/2 overflow-hidden relative"
            style={|s| s.opacity(0.9)}
            role={rake_zgx::zgx::semantics::Role::Group}
        >
            <ul>
                <li>"First"</li>
            </ul>
            <p
                select-text={true}
                wrap={true}
                ellipsis={true}
                max-lines={2}
            >
                "Line"
                <br/>
                {String::from("tail")}
            </p>
            <button
                aria-description="Runs the action"
                aria-expanded={false}
                focusable={true}
                on:event={move |_cx| {}}
                on:click={move |_modifiers| {}}
                on:key-down={move || {}}
                on:pointer-down={move |_cx| {}}
                on:input={move || {}}
            >
                "Run"
            </button>
        </article>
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
    let handle = ui.mount(rake::view!(zgx =>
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

#[test]
fn native_escape_hatch_embeds_a_zgx_view() {
    let mut ui = Ui::new(300., 200.);

    let handle = ui.mount(rake::view!(zgx =>
        <native>{rake_zgx::zgx::compose::text("native")}</native>
    ));

    assert!(handle.is_mounted());
}
