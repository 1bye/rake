//! Spike: `DirectLeaf` lowered through `view!(portable cx => ...)` mounts on
//! the zgx backend from the same source that drives `GpuiDirectBackend`.

use portable_counter::direct_leaf_setup;
use rake_reactive::Runtime;
use rake_zgx::portable::{PortableSetup as Setup, ZgxBackend};
use rake_zgx::zgx::reactive::Runtime as ZgxRuntime;
use rake_zgx::zgx::scene::{NodeId, NodeKind};
use rake_zgx::zgx::widgets::Ui;

fn collect_texts(ui: &Ui, node: NodeId) -> Vec<String> {
    let mut texts = Vec::new();
    let mut stack = vec![node];

    while let Some(node) = stack.pop() {
        let scene = ui.scene.borrow();

        if let NodeKind::Text { text, .. } = scene.kind(node) {
            texts.push(text.to_string());
        }

        stack.extend(scene.children(node).iter().copied());
    }

    texts
}

#[test]
fn direct_leaf_mounts_and_updates_on_zgx() {
    let zgx_runtime = ZgxRuntime::new();

    let mut ui = Ui::with_runtime(zgx_runtime.clone(), 400., 300.);
    let neutral = Runtime::new();
    let ncx = neutral.root_cx();
    let mut setup = Setup::<ZgxBackend>::new(ncx.clone(), zgx_runtime.clone());
    let leaf = direct_leaf_setup(&mut setup);
    let baseline = zgx_runtime.effect_count();
    let handle = ui.mount(leaf.view(&mut setup));

    zgx_runtime.flush();
    assert!(zgx_runtime.effect_count() > baseline);

    let texts = collect_texts(&ui, handle.node());
    assert!(texts.iter().any(|text| text == "0"));
    assert!(texts.iter().any(|text| text == "even"));
    assert_eq!(
        texts.iter().filter(|text| text.as_str() == "Row ").count(),
        3,
        "expected three keyed rows"
    );

    leaf.count.set(&ncx, 5);
    leaf.rows.set(&ncx, vec![7, 8]);
    neutral.flush();
    zgx_runtime.flush();
    ui.prepare_frame();

    let texts = collect_texts(&ui, handle.node());
    assert!(texts.iter().any(|text| text == "5"));
    assert!(texts.iter().any(|text| text == "10"));
    assert!(texts.iter().any(|text| text == "odd"));
    assert!(texts.iter().any(|text| text == "7"));
    assert!(texts.iter().any(|text| text == "8"));
    assert!(!texts.iter().any(|text| text == "1"));
    assert_eq!(
        texts.iter().filter(|text| text.as_str() == "Row ").count(),
        2,
        "expected two keyed rows after the update"
    );
}

#[test]
fn portable_component_mounts_and_updates_on_zgx() {
    let zgx_runtime = ZgxRuntime::new();

    let mut ui = Ui::with_runtime(zgx_runtime.clone(), 400., 300.);
    let neutral = Runtime::new();
    let mut ncx = neutral.root_cx();
    let control = portable_counter::CounterControl::default();

    ncx.provide(control.clone());

    let mut setup = Setup::<ZgxBackend>::new(ncx.clone(), zgx_runtime.clone());
    let baseline = zgx_runtime.effect_count();
    let handle = ui.mount(
        portable_counter::Counter::<ZgxBackend>::new(portable_counter::CounterProps {})
            .instantiate(&mut setup),
    );

    neutral.flush();
    zgx_runtime.flush();
    assert!(zgx_runtime.effect_count() > baseline);

    let texts = collect_texts(&ui, handle.node());

    assert!(texts.iter().any(|text| text == "Portable counter"));
    assert!(texts.iter().any(|text| text == "count is 0"));
    assert!(texts.iter().any(|text| text == "Count: "));
    assert!(texts.iter().any(|text| text == "0"));
    assert!(texts.iter().any(|text| text == "Row 1"));
    assert!(texts.iter().any(|text| text == "Row 3"));

    control.increment(&mut ncx);
    control.add_row(&mut ncx);
    neutral.flush();
    zgx_runtime.flush();
    ui.prepare_frame();

    let texts = collect_texts(&ui, handle.node());

    assert!(texts.iter().any(|text| text == "count is 1"));
    assert!(texts.iter().any(|text| text == "Row 4"));
    assert!(texts.iter().any(|text| text == "4"));
}
