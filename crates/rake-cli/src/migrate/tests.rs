use std::collections::BTreeSet;
use std::fs;

use super::{Report, run};

const BEFORE: &str = include_str!("fixtures/before.rs");
const PARTIAL: &str = include_str!("fixtures/partial.rs");

/// What `--write` leaves behind. `tests/portable-matrix` compiles these two
/// files and mounts them on every backend.
const AFTER: &str = include_str!("fixtures/after.rs");
const COMPLETED: &str = include_str!("fixtures/completed.rs");

/// Runs the command on one file and returns what it holds afterwards.
fn migrated(source: &str, extra: &[&str]) -> String {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lib.rs");

    fs::write(&path, source).unwrap();

    let mut arguments = vec!["portable".to_owned(), path.display().to_string()];

    arguments.extend(extra.iter().map(ToString::to_string));
    run(&arguments).unwrap();

    fs::read_to_string(path).unwrap()
}

fn report(source: &str, components: &[&str]) -> Report {
    let components: BTreeSet<_> = components.iter().map(ToString::to_string).collect();

    Report::new([("lib.rs", source)].into_iter(), &components).unwrap()
}

fn messages(source: &str, components: &[&str]) -> String {
    report(source, components).render(false)
}

#[test]
fn converts_a_named_component() {
    assert_eq!(
        migrated(BEFORE, &["--write", "--component", "Greeting"]),
        AFTER,
    );
}

#[test]
fn finishes_a_component_that_already_has_its_backend() {
    assert_eq!(migrated(PARTIAL, &["--write"]), COMPLETED);
}

#[test]
fn leaves_files_alone_without_write_or_a_name() {
    assert_eq!(migrated(BEFORE, &["--component", "Greeting"]), BEFORE);
    assert_eq!(migrated(BEFORE, &["--write"]), BEFORE);
    assert!(messages(BEFORE, &[]).contains("--component Greeting"));
}

#[test]
fn migrated_source_needs_nothing_more() {
    for source in [AFTER, COMPLETED] {
        let report = report(source, &[]);

        assert!(report.outputs.is_empty());
        assert!(
            report
                .render(false)
                .contains("review: 0 manual, 0 degrades"),
            "{}",
            report.render(false),
        );
    }
}

#[test]
fn signal_entity_goes_through_the_extension_trait() {
    let output = migrated(include_str!("fixtures/signal_entity.rs"), &["--write"]);

    assert!(
        output.contains("rake::reactive::SignalExt::entity(&count)"),
        "{output}"
    );
}

#[test]
fn old_macro_paths_are_renamed() {
    let output = migrated(
        "fn a(cx: &mut Cx) { rake_zgx::view! { <div /> }; native_view! { <div /> }; }\n",
        &["--write"],
    );

    assert!(output.contains("rake::view!"), "{output}");
    assert!(output.contains("zgx =>"), "{output}");
    assert!(!output.contains("native_view"), "{output}");
}

/// A component with anything uncertain is reported and left exactly as it was.
#[test]
fn refuses_what_needs_a_person() {
    let component = |signature: &str, body: &str| {
        format!(
            "use rake::reactive::Setup;\n\n#[rake::component]\nfn Widget{signature} {{\n{body}\n}}\n"
        )
    };

    let cases = [
        (
            "(label: SharedString, cx: &mut Setup) -> impl IntoElement",
            "view! { <div>{label}</div> }",
            "may be a GPUI type",
        ),
        (
            "(cx: &mut Setup) -> impl IntoElement",
            "cx.effect(|_| ());\nview! { <div /> }",
            "which runs once",
        ),
        (
            "(label: String, cx: &mut Setup) -> impl IntoElement",
            "view! { <div aria-label={label}>{label}</div> }",
            "read it through a memo",
        ),
        (
            "(cx: &mut Setup) -> impl IntoElement",
            "view! { <div style={|style| style.p_2()} /> }",
            "style closures",
        ),
        (
            "(cx: &mut Setup) -> impl IntoElement",
            "view! { <button on:click={|_, window, cx| window.refresh()}>\"Go\"</button> }",
            "three-argument",
        ),
        (
            "(cx: &mut Setup) -> impl IntoElement",
            "view! { <div class=\"group-hover/card:p-2\" /> }",
            "a variant backends skip",
        ),
        (
            "(cx: &mut Setup) -> impl IntoElement",
            "let open = cx.signal(false);\nview! { <div aria-expanded={open} /> }",
            "needs the value",
        ),
        (
            "(children: Vec<AnyElement>) -> impl IntoElement",
            "view! { <p>{children}</p> }",
            "`children` used other than",
        ),
        (
            "() -> impl IntoElement",
            "let id = 1;\nview! { <div>{id}</div> }",
            "which runs once",
        ),
    ];

    for (signature, body, reason) in cases {
        let source = component(signature, body);
        let report = report(&source, &["Widget"]);
        let text = report.render(false);

        assert!(report.outputs.is_empty(), "{source}\n{text}");
        assert!(text.contains(reason), "{reason}\n{text}");
        assert!(text.contains("`Widget` was left unchanged"), "{text}");
    }
}

/// The listener and the missing name are separate problems of one button.
#[test]
fn a_refused_handler_does_not_hide_markup_in_a_button() {
    let text = messages(
        "fn a() { view! { <button on:click={cx.listener(Self::go)}><span>{label}</span></button> }; }\n",
        &[],
    );

    assert!(text.contains("`cx.listener`"), "{text}");
    assert!(
        text.contains("needs aria-label or aria-labelledby"),
        "{text}"
    );
}

#[test]
fn concrete_callers_of_a_converted_component_are_listed() {
    let source = format!("{BEFORE}\nfn root() {{ view! {{ <Greeting /> }} }}\n");

    assert!(messages(&source, &["Greeting"]).contains("used in a concrete view!"));
}

#[test]
fn a_component_name_must_resolve_to_one_definition() {
    let components = BTreeSet::from(["Greeting".to_owned()]);
    let twice = [("a.rs", BEFORE), ("b.rs", BEFORE)];

    assert!(Report::new(twice.into_iter(), &components).is_err());
    assert!(Report::new([("a.rs", PARTIAL)].into_iter(), &components).is_err());
}

/// Regenerates the fixtures the matrix compiles:
/// `REGENERATE_MIGRATION_FIXTURES=1 cargo test -p rake-app-cli --bin rake regenerate`.
#[test]
fn regenerate_fixtures_on_request() {
    if std::env::var_os("REGENERATE_MIGRATION_FIXTURES").is_none() {
        return;
    }

    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures");

    fs::write(
        fixtures.join("after.rs"),
        migrated(BEFORE, &["--write", "--component", "Greeting"]),
    )
    .unwrap();
    fs::write(
        fixtures.join("completed.rs"),
        migrated(PARTIAL, &["--write"]),
    )
    .unwrap();
}

#[test]
fn reactive_children_become_portable_children() {
    let source = "use rake::reactive::Children;\n\n#[rake::component]\nfn Frame(children: Children) -> impl IntoElement {\n    view! { <div>{children}</div> }\n}\n";
    let output = migrated(source, &["--write", "--component", "Frame"]);

    assert!(
        output.contains("children: rake::portable::Children<B>"),
        "{output}"
    );
}

const SCREEN: &str = r#"
pub struct Screen {
    list: ScrollHandle,
    query: String,
}

impl Screen {
    fn new() -> Self {
        Self { list: ScrollHandle::new(), query: String::new() }
    }
}

impl Render for Screen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&self.query);

        view! {
            <div class="flex flex-col" style={|s| s.size_full()} on:key-down={cx.listener(Self::key)}>
                <div scroll={&self.list} class="overflow-y-scroll">{self.query.clone()}</div>
                <button on:click={cx.listener(Self::clear)}>
                    <span style={|s| s.text_color(RED)}>"Clear"</span>
                </button>
                <Legacy />
            </div>
        }
    }
}
"#;

#[test]
fn a_render_view_is_planned_as_a_host() {
    let report = report(SCREEN, &[]);
    let text = report.render(false);

    assert!(report.outputs.is_empty(), "{text}");

    for expected in [
        "`Screen` renders a plain view!",
        "rake::portable::gpui::setup(window, cx)",
        "The view! reads `self.list`, `self.query`",
        "setup.window_effect",
        "`on:key-down` is `gpui:on-key-down`",
        "`on:click` is `gpui:on-click`",
        "`style` is `gpui:style`",
        "`<Legacy>`: a component tag in view!(gpui) must be backend-generic",
        "drop the attribute and the handle",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }

    // The child of a hosted button may take hooks too, and is judged alone.
    assert_eq!(text.matches("`style` is `gpui:style`").count(), 2, "{text}");
    assert!(!text.contains("style closures are not portable"), "{text}");
    assert!(!text.contains("per-node native embed"), "{text}");
}

#[test]
fn a_scroll_handle_in_use_is_not_dropped() {
    let source = SCREEN.replace(
        "window.set_window_title(&self.query);",
        "self.list.scroll_to_item(0);",
    );

    let text = messages(&source, &[]);

    assert!(text.contains("`scroll` is `gpui:scroll`"), "{text}");
    assert!(!text.contains("drop the attribute"), "{text}");
    assert!(!text.contains("window_effect"), "{text}");
}

#[test]
fn a_component_scroll_handle_that_only_keeps_the_position_can_go() {
    let source = "fn a() { let list = ScrollHandle::new(); view! { <div scroll={&list} /> }; }\n";
    let text = messages(source, &[]);

    assert!(
        text.contains("`scroll={&list}` only keeps the scroll position"),
        "{text}"
    );

    let used = source.replace("view!", "watch(list.clone()); view!");

    assert!(messages(&used, &[]).contains("per-node native embed"));
}

#[test]
fn a_loop_written_as_component_children_is_reported() {
    let text = messages(
        "fn a() { view! { <Card>for row in rows { <Row id={row} /> }</Card> }; }\n",
        &[],
    );

    assert!(text.contains("does not take the component's"), "{text}");
}
