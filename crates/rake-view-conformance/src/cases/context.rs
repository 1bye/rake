//! Area 8: context inheritance through compound components.

use rake::portable::{Backend, Setup, Signal};

use crate::{Harness, Outcome, ensure};

#[derive(Clone)]
struct Flavor(&'static str);

#[rake::component]
fn Reader<B: Backend>(label: &'static str, cx: &mut Setup<B>) -> B::View {
    let flavor = cx
        .cx()
        .context::<Flavor>()
        .map_or("none", |flavor| flavor.0);

    rake::view! { cx =>
        <p>{format!("{label}={flavor}")}</p>
    }
}

#[rake::component]
fn Provider<B: Backend>(flavor: &'static str, shown: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    cx.cx().provide(Flavor(flavor));

    rake::view! { cx =>
        <div class="flex flex-col">
            <Reader label={"child"} />
            for row in vec![1_u32] {
                <Reader id={row} label={"row"} />
            }
            if shown.get(cx) {
                <Reader label={"branch"} />
            } else {
                <p>"hidden"</p>
            }
        </div>
    }
}

fn providers<B: Backend>(shown: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <Provider flavor={"mint"} shown={shown} />
            <Reader label={"sibling"} />
        </div>
    }
}

pub fn context_reaches_components_rows_and_branches<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let shown = cx.clone().signal(false);

    h.mount(move |setup| providers::<H::Backend>(shown, setup));

    // Built after mount, so the branch owner is created by a later flush.
    shown.set(&cx, true);
    h.settle();

    let texts = h.texts();

    for expected in ["child=mint", "row=mint", "branch=mint", "sibling=none"] {
        ensure!(
            texts.iter().any(|text| text == expected),
            "missing {expected:?}; presented {texts:?}"
        );
    }

    Ok(())
}

#[rake::component]
fn Wrapper<B: Backend>(children: Children<B>, cx: &mut Setup<B>) -> B::View {
    cx.cx().provide(Flavor("lime"));

    rake::view! { cx =>
        <div class="flex flex-col">{children}</div>
    }
}

fn compound<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Wrapper>
            <Reader label={"slot"} />
        </Wrapper>
    }
}

pub fn context_reaches_children_passed_as_markup<H: Harness>(h: &mut H) -> Outcome {
    h.mount(compound::<H::Backend>);

    let texts = h.texts();

    ensure!(
        texts.iter().any(|text| text == "slot=lime"),
        "a child passed as markup cannot see the wrapper's context: {texts:?}"
    );

    Ok(())
}
