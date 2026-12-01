//! Covers: markup layout, source preservation, and repository-wide fixed points.
//! Real: shared parser, source renderer, installed rustfmt, repository sources.
//! Doubles: none.
//! Requires: pinned rustfmt on PATH; no GPU.

use std::path::Path;

use super::{markup::format_source, rustfmt::Rustfmt, source};

fn formatted(source: &str) -> String {
    let mut rustfmt = Rustfmt::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (output, problems) = format_source(source, &mut rustfmt).unwrap();

    assert!(
        problems.is_empty(),
        "{:?}",
        problems.iter().map(|p| &p.message).collect::<Vec<_>>()
    );
    assert!(source::equivalent(source, &output), "{source}\n{output}");
    let (again, problems) = format_source(&output, &mut rustfmt).unwrap();

    assert!(problems.is_empty());
    assert_eq!(output, again, "not idempotent:\n{source}");

    output
}

#[test]
fn tags_children_and_attribute_order() {
    let output = formatted(
        r#"fn main() { view!{ <div style={|s|s.p_4()} class="px-3   rounded-md" id="root" aria-label="例"><span>"Saved"</span><img src="x" alt="y"/></div> }; }"#,
    );

    assert!(output.contains("<div\n"));
    assert!(output.contains("\n        style={|s| s.p_4()}\n        class=\"px-3   rounded-md\"\n        id=\"root\"\n        aria-label=\"例\"\n    >"), "{output}");
    assert!(output.contains("<span>\"Saved\"</span>"));
    assert!(output.contains("<img src=\"x\" alt=\"y\" />"));
}

#[test]
fn comments_and_multiline_literals_are_indivisible() {
    let source = r####"fn main() { view! {
    // before
    <div /* tag */ id /* name */ = /* value */ "x" style={|s| { /* rust */
        let text = r#"first
     second"#; // trailing rust
        s.child(text)
    }}>
        /* nested /* block */ comment */
        <span>"hi"</span> // trailing child
        // before closing
    </div> // after
}; }"####;

    let output = formatted(source);

    assert!(output.contains("r#\"first\n     second\"#"));
    assert!(output.contains("/* nested /* block */ comment */"));
}

#[test]
fn nested_views_properties_and_control_flow() {
    let output = formatted(
        r#"fn main() { rake::native_view!{<Panel heading={<h1>"Title"</h1>}><div>if let Some(x)=selected {<span>{x}</span>} else if other {<span/>} else {} match value { Some(x) if x>0=>{<span>{x}</span>}, _=>{} } for (i,row) in rows.iter().enumerate(){<p id={row.id}>{row.name}</p>} {items.map(|item| view!{<span id={item.id}>"Inner"</span>})}</div></Panel>}; }"#,
    );

    assert!(output.contains("if let Some(x) = selected {"), "{output}");
    assert!(output.contains("} else if other {"), "{output}");
    assert!(output.contains("Some(x) if x > 0 => {"), "{output}");
    assert!(
        output.contains("for (i, row) in rows.iter().enumerate() {"),
        "{output}"
    );
    assert!(output.contains("view! {\n"), "{output}");
}

#[test]
fn malformed_invocation_is_untouched_and_siblings_still_format() {
    let source = "fn main() { view! { <div><span></div> }; view!{<div><span/></div>}; }";
    let mut rustfmt = Rustfmt::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (output, problems) = format_source(source, &mut rustfmt).unwrap();

    assert_eq!(problems.len(), 1);
    assert!(problems[0].line == 1 && problems[0].column > 1);
    assert!(output.contains("view! { <div><span></div> }"), "{output}");
    assert!(output.contains("<div>\n        <span/>"));
    assert!(source::equivalent(source, &output));
}

#[test]
fn unquoted_text_keeps_lowered_whitespace() {
    let input = r#"fn main() { view! { <p>Hello <strong>world</strong>! " literal " end if ready {Hello <strong>world</strong>!} match choice { _ => {Good <em>day</em>!} }</p> }; }"#;
    let output = formatted(input);

    fn texts(source: &str) -> Vec<String> {
        fn collect(nodes: &[rake_view_syntax::Node], output: &mut Vec<String>) {
            for node in nodes {
                match node {
                    rake_view_syntax::Node::Text(text) => output.push(text.value()),
                    rake_view_syntax::Node::Element(element) => collect(&element.children, output),
                    rake_view_syntax::Node::If {
                        then_nodes,
                        else_nodes,
                        ..
                    } => {
                        collect(then_nodes, output);
                        collect(else_nodes, output);
                    }
                    rake_view_syntax::Node::Match { arms, .. } => {
                        for arm in arms {
                            collect(&arm.children, output);
                        }
                    }
                    rake_view_syntax::Node::For { children, .. } => collect(children, output),
                    _ => {}
                }
            }
        }
        let invocation = crate::view_source::invocations(source).unwrap().remove(0);
        let view: rake_view_syntax::View = syn::parse2(invocation.tokens).unwrap();
        let mut output = Vec::new();

        collect(&view.root().children, &mut output);

        output
    }
    assert_eq!(texts(input), texts(&output));
}

#[test]
fn project_width_tabs_and_unicode() {
    let directory = tempfile::tempdir().unwrap();

    std::fs::write(
        directory.path().join("rustfmt.toml"),
        "max_width = 60\ntab_spaces = 2\nhard_tabs = true\nedition = \"2024\"\n",
    )
    .unwrap();
    let mut rustfmt = Rustfmt::load(directory.path()).unwrap();
    let input = "fn main() {\n\tview!{<div id=\"ééééééééééééééééééééééééééééééé\"><span>\"x\"</span></div>};\n}";
    let (output, problems) = format_source(input, &mut rustfmt).unwrap();

    assert!(problems.is_empty());
    assert!(output.contains("\n\t\t<div id="), "{output}");
    assert!(
        !output.contains("<div\n"),
        "width must count characters, not UTF-8 bytes: {output}"
    );
    let (again, _) = format_source(&output, &mut rustfmt).unwrap();

    assert_eq!(output, again);
}

#[test]
fn tag_width_counts_literal_text_and_closing_delimiters() {
    let directory = tempfile::tempdir().unwrap();
    let literal = format!("\"{}\"", " >".repeat(13));

    for close in [">", " />"] {
        let opening = format!("<div id={literal}{close}");
        let width = 4 + opening.chars().count();

        for (width, split) in [(width, false), (width - 1, true)] {
            std::fs::write(
                directory.path().join("rustfmt.toml"),
                format!("max_width = {width}\n"),
            )
            .unwrap();
            let mut rustfmt = Rustfmt::load(directory.path()).unwrap();
            let closing = if close == ">" { "</div>" } else { "" };
            let input = format!("fn main() {{ view! {{ {opening}{closing} }}; }}");

            let (output, problems) = format_source(&input, &mut rustfmt).unwrap();

            assert!(problems.is_empty());
            assert!(source::equivalent(&input, &output), "{output}");
            assert_eq!(output.contains("<div\n"), split, "width {width}: {output}");
            assert!(
                output.lines().all(|line| line.chars().count() <= width),
                "{output}"
            );

            let (again, problems) = format_source(&output, &mut rustfmt).unwrap();

            assert!(problems.is_empty());
            assert_eq!(output, again);
        }
    }
}

#[test]
fn every_repository_view_is_token_equivalent_and_idempotent() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    let tracked = std::process::Command::new("git")
        .args(["ls-files", "-z", "*.rs"])
        .current_dir(root)
        .output()
        .unwrap();

    assert!(tracked.status.success());
    let tracked = String::from_utf8(tracked.stdout).unwrap();
    let mut count = 0;
    let mut invalid = 0;

    for relative in tracked.split('\0').filter(|path| !path.is_empty()) {
        let path = root.join(relative);
        let source = std::fs::read_to_string(&path).unwrap();
        let invocations = crate::view_source::invocations(&source).unwrap_or_default();

        count += invocations.len();

        if invocations.is_empty() {
            continue;
        }

        let mut rustfmt = Rustfmt::load(path.parent().unwrap()).unwrap();
        let (once, problems) = format_source(&source, &mut rustfmt).unwrap();
        let expected_errors = expected_errors(&source);

        assert_eq!(
            problems.len(),
            expected_errors,
            "{}: {:?}",
            path.display(),
            problems.iter().map(|p| &p.message).collect::<Vec<_>>()
        );
        invalid += expected_errors;
        assert!(
            source::equivalent(&source, &once),
            "tokens/comments changed: {}",
            path.display()
        );
        let before = crate::view_source::invocations(&source).unwrap();
        let after = crate::view_source::invocations(&once).unwrap();

        assert_eq!(before.len(), after.len(), "{}", path.display());

        for (before, after) in before.into_iter().zip(after) {
            let valid = syn::parse2::<rake_view_syntax::View>(before.tokens.clone())
                .and_then(|view| view.layout().map(|_| ()))
                .is_ok();

            if valid {
                let view = syn::parse2::<rake_view_syntax::View>(after.tokens.clone()).unwrap();

                assert_closing_line(view.layout().unwrap(), &path);
            } else {
                let before_range = source::span_range(&source, before.open, before.close);
                let after_range = source::span_range(&once, after.open, after.close);

                assert_eq!(
                    source[before_range],
                    once[after_range],
                    "invalid invocation changed: {}",
                    path.display()
                );
            }

            assert_eq!(
                token_atoms(before.tokens),
                token_atoms(after.tokens),
                "macro token stream: {}",
                path.display()
            );
        }

        let (twice, problems) = format_source(&once, &mut rustfmt).unwrap();

        assert_eq!(problems.len(), expected_errors);
        assert_eq!(once, twice, "not idempotent: {}", path.display());
    }

    assert!(
        count > 0 && invalid > 0,
        "repository and compile-fail sources must both be covered"
    );
    eprintln!(
        "Verified {count} repository view! invocations, including {invalid} invalid invocations left unchanged"
    );
}

fn token_atoms(tokens: proc_macro2::TokenStream) -> Vec<String> {
    let mut output = Vec::new();

    for token in tokens {
        if let proc_macro2::TokenTree::Group(group) = token {
            output.push(format!("open:{:?}", group.delimiter()));
            output.extend(token_atoms(group.stream()));
            output.push(format!("close:{:?}", group.delimiter()));
        } else {
            output.push(token.to_string());
        }
    }

    output
}

#[test]
fn deeply_indented_rust_keeps_indentation_when_rustfmt_cannot_fit_a_line() {
    let source = format!(
        "fn main() {{ view! {{ {}<button on:click={{cx.listener(|this, _, _, cx| {{
            if let Some((property, value)) = this.style_text.split_once(':') {{
                this.edit_style(rake::inspection::StyleEdit::Set {{ declaration: rake::inspection::StyleDeclaration {{
                    property: property.trim().into(), value: value.trim().trim_end_matches(';').into(), enabled: true,
                }}}});
            }} else {{ this.error = Some(\"Use property: value\".into()); }}
            cx.notify();
        }})}}>\"Apply\"</button>{} }}; }}",
        "<div>".repeat(9),
        "</div>".repeat(9),
    );

    let output = formatted(&source);

    assert!(
        !output.contains("Set { declaration:"),
        "complex closure was left unformatted: {output}"
    );
}

#[test]
fn nested_invalid_views_are_reported_and_other_macro_bodies_are_opaque() {
    let source = "fn main() { rsx!{<div  id = \"keep\"/>}; view! { <div>{(view! { <span>\n        </div> }, view!{<div><span/></div>})}</div> }; }";
    let mut rustfmt = Rustfmt::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (output, problems) = format_source(source, &mut rustfmt).unwrap();

    assert_eq!(problems.len(), 1);
    assert!(
        output.contains("view! { <span>\n        </div> }"),
        "{output}"
    );
    assert!(output.contains("rsx!{<div  id = \"keep\"/>}"), "{output}");
    assert!(
        output.contains("<div>\n"),
        "valid nested sibling did not format: {output}"
    );
    assert!(source::equivalent(source, &output));
}

fn expected_errors(source: &str) -> usize {
    fn errors(invocation: crate::view_source::Invocation) -> usize {
        let mut count = 0;

        crate::view_source::nested_views(invocation.tokens.clone(), &mut |invocation| {
            count += errors(invocation);
        });

        count
            + usize::from(
                syn::parse2::<rake_view_syntax::View>(invocation.tokens)
                    .and_then(|view| view.layout().map(|_| ()))
                    .is_err(),
            )
    }

    crate::view_source::invocations(source)
        .unwrap()
        .into_iter()
        .map(errors)
        .sum()
}

#[test]
fn markup_property_comments_keep_their_exact_bytes() {
    formatted(
        "fn main() { view! { <Panel heading= // before brace   \n { // before child   \n <h1>\"Title\"</h1> // after child   \n /* before close */ }>\"body\"</Panel> }; }",
    );
}

#[test]
fn inline_mixed_content_keeps_its_closing_tag_before_a_blank_line() {
    let input = r#"fn main() { view! {
        <div>
            <p class="text-3xl font-bold">Count: {self.count.to_string()}</p>

            <span>"Next"</span>
        </div>
    }; }"#;

    let output = formatted(input);

    assert!(
        output.contains("<p class=\"text-3xl font-bold\">Count: {self.count.to_string()}</p>\n\n"),
        "{output}"
    );
    let repaired = formatted(&input.replace("to_string()}</p>", "to_string()}\n            </p>"));

    assert_eq!(output, repaired);
}

#[test]
fn wide_mixed_content_moves_the_whole_run_below_the_opening_tag() {
    let opening_fits = formatted(
        r#"fn main() { view! { <div><p class="text-3xl font-bold">Count after all of the buttons have been pressed: {self.count.to_string()}</p></div> }; }"#,
    );

    assert!(opening_fits.contains("<p class=\"text-3xl font-bold\">\n            Count after all of the buttons have been pressed: {self.count.to_string()}\n        </p>"), "{opening_fits}");
    let input = r#"fn main() { view! { <div><p class="text-3xl font-bold" aria-label="A deliberately long label for the paragraph">Count: {self.count.to_string()}</p></div> }; }"#;
    let output = formatted(input);

    assert!(
        output.contains(">\n            Count: {self.count.to_string()}\n        </p>"),
        "{output}"
    );
}

#[test]
fn sibling_and_attribute_blank_lines_collapse_to_one_without_adding_any() {
    let input = r#"fn main() { view! {
        <Panel
            first={1}


            second={2}
            third={3}
        >
            <span>"First"</span>


            // next group

            <span>"Second"</span>
            <span>"Third"</span>
            if ready {
                <span>"Branch one"</span>


                <span>"Branch two"</span>
            }
        </Panel>
    }; }"#;

    let output = formatted(input);

    assert!(
        output.contains("first={1}\n\n        second={2}\n        third={3}"),
        "{output}"
    );
    assert!(output.contains("</span>\n\n        // next group\n\n        <span>\"Second\"</span>\n        <span>\"Third\"</span>"), "{output}");
    assert!(
        output.contains("<span>\"Branch one\"</span>\n\n            <span>\"Branch two\"</span>"),
        "{output}"
    );
    assert!(!output.contains("\n\n\n"), "{output}");
}

fn assert_closing_line(layout: &rake_view_syntax::Layout, path: &Path) {
    use rake_view_syntax::LayoutKind;

    if layout.kind == LayoutKind::Element && layout.children.len() > 2 {
        let opening = &layout.children[0];
        let first = &layout.children[1];
        let last = &layout.children[layout.children.len() - 2];
        let closing = layout.children.last().unwrap();

        if opening.end.end().line == first.start.start().line {
            assert_eq!(
                last.end.end().line,
                closing.start.start().line,
                "{}:{}: inline content has a detached closing tag",
                path.display(),
                opening.start.start().line
            );
        }
    }

    for child in &layout.children {
        assert_closing_line(child, path);
    }
}

#[test]
fn reactive_context_prefix_is_preserved() {
    let output = formatted(
        r#"fn main() { view! { app /* context */ => <section><p>{count}</p></section> }; }"#,
    );

    assert!(output.contains("app /* context */ => <section>"));
    assert!(output.contains("<section>\n"));
}
