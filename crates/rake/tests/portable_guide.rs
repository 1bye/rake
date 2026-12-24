//! Covers: the GPUI-side samples of `docs/guides/portable-views.md`: the host,
//! the `gpui:` hooks, a `<native>` element and the pre-migration forms.
//! Real: GPUI entities, layout and key dispatch.
//! Doubles: GPUI TestPlatform (scheduler, text system, window/GPU backend).
//! Requires: view-test-support; no display or GPU.

#![cfg(not(target_family = "wasm"))]

use rake::gpui::{
    self, AnyElement, Context, IntoElement, Modifiers, Render, VisualTestContext, Window, point,
    prelude::*, px,
};
use rake::portable::{Backend, Setup};

// snippet:native
/// GPUI is the backend whose native view is `AnyElement`, so this component
/// builds only there, and the compiler says so anywhere else.
#[rake::component]
fn Meter<B: Backend<NativeView = AnyElement>>(percent: u16, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-1">
            <span>"Disk"</span>
            <native>
                {
                    gpui::div()
                        .w(px(f32::from(percent)))
                        .h(px(4.))
                        .debug_selector(|| "meter".into())
                        .into_any_element()
                }
            </native>
        </div>
    }
}
// end snippet

struct Toolbar {
    tools: Vec<&'static str>,
    picked: Option<&'static str>,
}

// snippet:gpui-host
impl Render for Toolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);

        rake::view!(gpui setup =>
            <div class="flex flex-col gap-2">
                for tool in &self.tools {
                    <button
                        id={*tool}
                        aria-label={*tool}
                        gpui:on-click={
                            let tool = *tool;

                            cx.listener(move |this, _, _, cx| {
                                this.picked = Some(tool);
                                cx.notify();
                            })
                        }
                    >
                        {*tool}
                    </button>
                }
                <Meter percent={40} />
                {gpui::div().child("Any GPUI element")}
            </div>
        )
    }
}
// end snippet

struct Editor {
    saved: u32,
}

impl Editor {
    fn save(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.saved += 1;
        cx.notify();
    }
}

mod before_split {
    use super::*;

    impl Render for Editor {
        // snippet:split-before
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            rake::view! {
                <button id="save" style={|s| s.w(px(120.))} on:click={cx.listener(Self::save)}>
                    "Save"
                </button>
            }
        }
        // end snippet
    }
}

struct PortableEditor(Editor);

impl PortableEditor {
    fn save(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.0.saved += 1;
        cx.notify();
    }
}

impl Render for PortableEditor {
    // snippet:split-after
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);

        rake::view!(gpui setup =>
            <button
                id="save"
                gpui:style={|element| element.w(px(120.))}
                gpui:on-click={cx.listener(Self::save)}
            >
                "Save"
            </button>
        )
    }
    // end snippet
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Each view starts with the button under test.
fn click_first(cx: &mut VisualTestContext) {
    cx.simulate_click(point(px(10.), px(8.)), Modifiers::default());
    draw(cx);
}

#[gpui::test]
fn hosted_markup_runs_listeners_and_paints_native_elements(cx: &mut gpui::TestAppContext) {
    let (toolbar, cx) = cx.add_window_view(|_, _| Toolbar {
        tools: vec!["Pan", "Zoom"],
        picked: None,
    });

    draw(cx);

    assert_eq!(cx.debug_bounds("meter").unwrap().size.width, px(40.));

    click_first(cx);

    assert_eq!(cx.read(|cx| toolbar.read(cx).picked), Some("Pan"));
}

#[gpui::test]
fn both_editors_save(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, _| PortableEditor(Editor { saved: 0 }));

    draw(cx);
    click_first(cx);

    assert_eq!(cx.read(|cx| editor.read(cx).0.saved), 1);

    let (editor, cx) = cx.add_window_view(|_, _| Editor { saved: 0 });

    draw(cx);
    click_first(cx);

    assert_eq!(cx.read(|cx| editor.read(cx).saved), 1);
}

/// What `rake migrate portable` converts in the guide, as it was before.
#[cfg(feature = "experimental-reactive")]
#[path = "../../rake-cli/src/migrate/fixtures/before.rs"]
mod before;

/// The forms the guide migrates away from, which need the GPUI reactive
/// runtime.
#[cfg(feature = "experimental-reactive")]
mod reactive {
    use rake::gpui::IntoElement;

    mod children {
        use super::*;

        // snippet:children-before
        use rake::reactive::Children;

        #[rake::component]
        pub fn Card(heading: String, children: Children) -> impl IntoElement {
            rake::view! {
                <div class="flex flex-col gap-2">
                    <h2>{heading}</h2>
                    <div>{children}</div>
                </div>
            }
        }
        // end snippet
    }

    mod entity {
        // snippet:signal-entity
        use rake::gpui::{App, Entity};
        use rake::reactive::{Signal, SignalExt};

        /// A GPUI-only helper that needs the entity behind a signal.
        pub fn backing(count: Signal<u32>, cx: &App) -> Entity<u32> {
            count.entity(cx)
        }
        // end snippet

        const _: fn(Signal<u32>, &App) -> Entity<u32> = backing;
    }
}
