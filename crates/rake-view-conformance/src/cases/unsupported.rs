//! Area 11: unsupported style and capability behaviour.

use rake::portable::{Backend, Capability, Setup, Signal};

use crate::{Harness, HarnessExt, Outcome, capture_warnings, ensure, ensure_eq};

fn probe<B: Backend>(rows: Signal<Vec<u32>>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col shadow-md">
            <p>{format!("rows {}", rows.get(cx).len())}</p>
            <ul class="flex flex-col overflow-y-scroll">
                for row in rows.get(cx) {
                    <li id={row} class="shadow-sm">
                        <span>{row}</span>
                    </li>
                }
            </ul>
        </div>
    }
}

pub fn unsupported_utilities_warn_once_per_site<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let rows = cx.clone().signal(vec![1_u32, 2, 3]);

    let (texts, warnings) = capture_warnings(|| {
        h.mount(move |setup| probe::<H::Backend>(rows, setup));

        // Repeated construction and new rows at one source site stay quiet.
        for next in [vec![3, 2, 1], vec![3, 2, 1, 4], vec![5]] {
            rows.set(&cx, next);
            h.settle();
        }

        h.texts()
    });

    ensure!(
        texts.iter().any(|text| text == "rows 1") && texts.iter().any(|text| text == "5"),
        "skipped styles must not drop content: {texts:?}"
    );

    let mut skipped = warnings
        .iter()
        .map(|warning| warning.item.as_str())
        .collect::<Vec<_>>();

    let mut expected = H::skipped_utilities().to_vec();

    skipped.sort_unstable();
    expected.sort_unstable();
    ensure_eq!(skipped, expected, "one warning per unsupported source site");

    for warning in &warnings {
        ensure_eq!(
            warning.backend.as_str(),
            H::NAME,
            "warning names the backend"
        );
        ensure!(
            warning.location.contains("unsupported.rs:"),
            "warning names the authored site: {warning:?}"
        );
    }

    Ok(())
}

fn fallback<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            if B::supports(Capability::Shadow) {
                <p>"shadowed"</p>
            } else {
                <p>"outlined"</p>
            }
            if B::supports(Capability::Inspection) {
                <p>"inspectable"</p>
            } else {
                <p>"opaque"</p>
            }
        </div>
    }
}

pub fn capability_queries_choose_a_branch_without_warnings<H: Harness>(h: &mut H) -> Outcome {
    let (texts, warnings) = capture_warnings(|| {
        h.mount(fallback::<H::Backend>);

        h.texts()
    });

    let shadow = if H::Backend::supports(Capability::Shadow) {
        "shadowed"
    } else {
        "outlined"
    };

    let inspection = if H::Backend::supports(Capability::Inspection) {
        "inspectable"
    } else {
        "opaque"
    };

    ensure!(
        texts.iter().any(|text| text == shadow) && texts.iter().any(|text| text == inspection),
        "capability branches: {texts:?}"
    );
    ensure!(
        warnings.is_empty(),
        "an explicit capability query warned: {warnings:?}"
    );

    Ok(())
}

fn skipped<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="shadow-lg">
            <p>"recorded"</p>
        </div>
    }
}

pub fn skipped_items_are_recorded_for_inspection<H: Harness>(h: &mut H) -> Outcome {
    h.mount(skipped::<H::Backend>);
    ensure!(h.has_text("recorded"), "content is missing");

    let omissions = h
        .omissions()
        .ok_or("inspection keeps no record of skipped items")?;

    ensure!(
        omissions
            .iter()
            .any(|omission| omission.item == "shadow-lg"),
        "the skipped utility is not recorded: {omissions:?}"
    );

    Ok(())
}
