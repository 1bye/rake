//! Mounts the portable example components, unchanged, on the record backend.

use portable_counter::{Counter, CounterControl, CounterProps, direct_leaf_setup, twin_card};
use rake_record_backend::{Host, RecordBackend};
use rake_view_core::portable::{Modifiers, PointerButton, Setup, Signal};

fn texts(host: &Host) -> Vec<String> {
    host.painted()
        .iter()
        .filter_map(|painted| painted.text.clone())
        .collect()
}

fn has(host: &Host, text: &str) -> bool {
    texts(host).iter().any(|present| present == text)
}

/// Clicks the button with this accessible name.
fn click(host: &mut Host, name: &str) {
    let painted = host
        .painted()
        .iter()
        .find(|painted| {
            painted
                .node
                .upgrade()
                .is_some_and(|node| node.aria_label.as_deref() == Some(name))
        })
        .unwrap_or_else(|| panic!("no button named {name:?}: {:?}", texts(host)));

    let x = painted.x + painted.width / 2.;
    let y = painted.y + painted.height / 2.;

    host.pointer(x, y, PointerButton::Primary, Modifiers::default());
}

/// The texts of the keyed rows: each row shows its badge and its number.
fn rows(host: &Host) -> Vec<String> {
    texts(host)
        .into_iter()
        .filter(|text| text.starts_with("Row "))
        .collect()
}

#[test]
fn portable_counter_mounts_and_responds() {
    let mut host = Host::new(800., 600.);
    let control = CounterControl::default();
    let mut cx = host.cx();

    cx.provide(control.clone());
    host.mount(|setup| Counter::<RecordBackend>::new(CounterProps {}).instantiate(setup));

    let state = || control.state(&host.cx()).expect("the control is installed");

    assert_eq!(state(), "count=0; rows=[1, 2, 3]");
    assert!(has(&host, "Portable counter"));
    assert!(has(&host, "count is 0"));
    assert!(has(&host, "Inspection capability is enabled"));
    assert_eq!(rows(&host), ["Row 1", "Row 2", "Row 3"]);

    click(&mut host, "Increment");
    click(&mut host, "Add row");
    click(&mut host, "Reverse");
    click(&mut host, "Remove");

    assert_eq!(
        control.state(&host.cx()).as_deref(),
        Some("count=1; rows=[4, 3, 2]")
    );
    assert!(has(&host, "count is 1"));
    assert_eq!(rows(&host), ["Row 4", "Row 3", "Row 2"]);

    // Programmatic control reaches the window through the scheduled flush.
    control.increment(&mut host.cx());
    host.settle();
    assert!(has(&host, "count is 2"));

    let skipped = host
        .omissions()
        .into_iter()
        .map(|omission| omission.item)
        .collect::<Vec<_>>();

    assert_eq!(skipped, ["overflow-y-scroll"]);

    host.unmount();
    assert!(texts(&host).is_empty());
}

#[test]
fn direct_leaf_mounts_and_responds() {
    let mut host = Host::new(800., 600.);

    host.mount(|setup: &mut Setup<RecordBackend>| {
        let leaf = direct_leaf_setup(setup);

        leaf.view(setup)
    });

    assert!(has(&host, "even"));

    click(&mut host, "Increment");
    assert!(has(&host, "odd") && !has(&host, "even"));

    click(&mut host, "Add row");

    let row_numbers = texts(&host)
        .into_iter()
        .skip_while(|text| text != "Row ")
        .filter(|text| text != "Row ")
        .collect::<Vec<_>>();

    assert_eq!(row_numbers, ["1", "2", "3", "4"]);
}

#[test]
fn one_view_helper_used_twice_keeps_separate_state() {
    let mut host = Host::new(800., 600.);
    let mut cx = host.cx();
    let first = cx.signal(1_u32);
    let second = cx.signal(2_u32);

    host.mount(move |setup| {
        let cards = [first, second].map(|label: Signal<u32>| twin_card(setup, label));

        cards.into_iter().next_back().expect("two cards")
    });

    assert!(has(&host, "2"));

    second.set(&host.cx(), 20);
    host.settle();
    assert!(has(&host, "20"));
}
