//! Area 1: static primitive construction and accessibility names.

use rake::portable::{Backend, Setup, ThemeColor};

use crate::{Accessible, Harness, HarnessExt, Outcome, ensure, ensure_eq};

fn document<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <section class="flex flex-col">
            <h1>"Title"</h1>
            <h3>"Subtitle"</h3>
            <article class="flex flex-col">
                <p>
                    <span>"plain "</span>
                    <strong>"strong"</strong>
                    <em>"emphasis"</em>
                </p>
            </article>
            <ul class="flex flex-col">
                <li>"First item"</li>
                <li>"Second item"</li>
            </ul>
            <p>
                "Before break"
                <br/>
                "After break"
            </p>
        </section>
    }
}

pub fn static_primitives_present_text<H: Harness>(h: &mut H) -> Outcome {
    h.mount(document::<H::Backend>);

    let texts = h.texts();

    for expected in [
        "Title",
        "Subtitle",
        "plain ",
        "strong",
        "emphasis",
        "First item",
        "Second item",
        "Before break",
        "After break",
    ] {
        ensure!(
            texts.iter().any(|text| text == expected),
            "missing static text {expected:?}; presented {texts:?}"
        );
    }

    Ok(())
}

fn nodes<H: Harness>(h: &mut H) -> Result<Vec<Accessible>, String> {
    h.accessibility()
        .ok_or_else(|| "no accessibility tree is exposed headlessly".to_owned())
}

pub fn semantic_roles_are_exposed<H: Harness>(h: &mut H) -> Outcome {
    h.mount(document::<H::Backend>);

    let nodes = nodes(h)?;
    let count = |role: &str| nodes.iter().filter(|node| node.role == role).count();

    ensure_eq!(count("heading"), 2, "heading nodes in {nodes:?}");
    ensure_eq!(count("article"), 1, "article nodes in {nodes:?}");
    ensure_eq!(count("list"), 1, "list nodes in {nodes:?}");
    ensure_eq!(count("list-item"), 2, "list item nodes in {nodes:?}");

    Ok(())
}

fn landmarks<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <header aria-label="Site">
                <span>"Title"</span>
            </header>
            <nav aria-label="Sections">
                <span>"Links"</span>
            </nav>
            <main>
                <span>"Body"</span>
            </main>
            <aside aria-label="Related">
                <span>"More"</span>
            </aside>
            <footer>
                <span>"Legal"</span>
            </footer>
            <div role="navigation" aria-label="Pages">
                <span>"Next"</span>
            </div>
        </div>
    }
}

pub fn landmark_roles_are_exposed<H: Harness>(h: &mut H) -> Outcome {
    h.mount(landmarks::<H::Backend>);

    let nodes = nodes(h)?;

    let roles = [
        "banner",
        "complementary",
        "contentinfo",
        "main",
        "navigation",
    ];

    let mut found = nodes
        .iter()
        .filter(|node| roles.contains(&node.role.as_str()))
        .map(|node| (node.role.as_str(), node.name.as_str()))
        .collect::<Vec<_>>();

    found.sort_unstable();
    ensure_eq!(
        found,
        vec![
            ("banner", "Site"),
            ("complementary", "Related"),
            ("contentinfo", ""),
            ("main", ""),
            ("navigation", "Pages"),
            ("navigation", "Sections"),
        ],
        "landmark nodes in {nodes:?}"
    );

    Ok(())
}

fn alert<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <div role="alert" aria-label="Saving failed">
                <p>"Saving failed"</p>
            </div>
        </div>
    }
}

pub fn alert_role_is_exposed<H: Harness>(h: &mut H) -> Outcome {
    h.mount(alert::<H::Backend>);

    let nodes = nodes(h)?;

    ensure!(
        nodes
            .iter()
            .any(|node| node.role == "alert" && node.name == "Saving failed"),
        "no named alert in {nodes:?}"
    );

    Ok(())
}

fn buttons<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <button id="close-dialog" aria-label="Close dialog" on:click={move || {}}>"x"</button>
            <button id="save-now" on:click={move || {}}>"Save changes"</button>
            <div id="toolbar" aria-label="Formatting tools" class="flex flex-row">
                <span>"B"</span>
            </div>
        </div>
    }
}

pub fn button_accessible_names<H: Harness>(h: &mut H) -> Outcome {
    h.mount(buttons::<H::Backend>);

    let nodes = nodes(h)?;

    let mut names = nodes
        .iter()
        .filter(|node| node.role == "button")
        .map(|node| node.name.as_str())
        .collect::<Vec<_>>();

    names.sort_unstable();
    ensure_eq!(
        names,
        vec!["Close dialog", "Save changes"],
        "button names: the aria-label, else the visible label"
    );
    ensure!(
        nodes.iter().any(|node| node.name == "Formatting tools"),
        "the container aria-label is missing from {nodes:?}"
    );

    Ok(())
}

fn embedded<B: Backend>(native: fn(&'static str) -> B::NativeView, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <div class="bg-accent w-20 h-6"></div>
            <native>{native("native leaf")}</native>
            <div class="bg-danger w-20 h-6"></div>
        </div>
    }
}

pub fn native_embed_renders_between_siblings<H: Harness>(h: &mut H) -> Outcome {
    h.mount(|cx| embedded::<H::Backend>(H::native_text, cx));

    ensure!(
        h.has_text("native leaf"),
        "the native view is not presented"
    );

    let before = h.marked(ThemeColor::Accent);
    let after = h.marked(ThemeColor::Danger);

    ensure!(
        before.len() == 1 && after.len() == 1,
        "expected both portable siblings to paint"
    );
    let below = after[0].y > before[0].y + before[0].height;

    ensure!(
        below,
        "the native leaf takes no space between its siblings: {before:?} {after:?}"
    );

    Ok(())
}
