//! What a retained backend has to keep when it rebuilds a row, built from the
//! public reactive API.

use rake_record_backend::{Host, RecordBackend};
use rake_view_core::portable::{Modifiers, PointerButton, Setup, Signal};

#[derive(Clone, PartialEq)]
struct Item {
    key: u32,
    title: &'static str,
}

/// A stateful component nested inside a row's markup and inside a branch.
#[rake_view_core::component]
fn Tally<B: rake_view_core::portable::Backend>(cx: &mut Setup<B>) -> B::View {
    let clicks = cx.signal(0_u32);

    rake_view_core::view! { cx =>
        <button
            id="tally"
            aria-label="Tally"
            class="w-20 h-6"
            on:click={
                move |cx| {
                    clicks.update(cx, |clicks| *clicks += 1);
                }
            }
        >
            "Tally"
        </button>
    }
}

#[rake_view_core::component]
fn Count<B: rake_view_core::portable::Backend>(cx: &mut Setup<B>) -> B::View {
    let clicks = cx.signal(0_u32);

    rake_view_core::view! { cx =>
        <div class="flex flex-row">
            <button
                id="count"
                aria-label="Count"
                class="w-20 h-6"
                on:click={
                    move |cx| {
                        clicks.update(cx, |clicks| *clicks += 1);
                    }
                }
            >
                "Count"
            </button>
            <p>{format!("counted {}", clicks.get(cx))}</p>
        </div>
    }
}

fn list<B: rake_view_core::portable::Backend>(
    items: Signal<Vec<Item>>,
    cx: &mut Setup<B>,
) -> B::View {
    rake_view_core::view! { portable cx =>
        <ul class="flex flex-col">
            for item in items.get(cx) {
                <li id={item.key}>
                    <span>{item.title}</span>
                    if item.key == 1 {
                        <Count/>
                    } else {
                        <Tally/>
                    }
                </li>
            }
        </ul>
    }
}

#[test]
fn a_rebuilt_row_keeps_the_state_of_its_branches() {
    let mut host = Host::new(800., 600.);
    let cx = host.cx();

    let items = cx.clone().signal(vec![Item {
        key: 1,
        title: "draft",
    }]);

    host.mount(move |setup| list::<RecordBackend>(items, setup));

    let (x, y) = host
        .painted()
        .iter()
        .find(|painted| {
            painted
                .node
                .upgrade()
                .is_some_and(|node| node.aria_label.as_deref() == Some("Count"))
        })
        .map(|painted| (painted.x + 1., painted.y + 1.))
        .expect("the nested button is painted");

    host.pointer(x, y, PointerButton::Primary, Modifiers::default());

    items.set(
        &cx,
        vec![
            Item {
                key: 1,
                title: "published",
            },
            Item {
                key: 2,
                title: "new",
            },
        ],
    );
    host.settle();

    let texts = host
        .painted()
        .iter()
        .filter_map(|painted| painted.text.clone())
        .collect::<Vec<_>>();

    assert!(texts.iter().any(|text| text == "published"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "counted 1"), "{texts:?}");
}
