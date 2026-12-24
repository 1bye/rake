//! Covers: markup grammar, checked attributes/utilities, and loop identity diagnostics.
//! Real: syn parser and GPUI code generator.
//! Doubles: none.
//! Requires: no display or GPU.

use quote::quote;

use super::View;

fn expand(source: &str) -> syn::Result<proc_macro2::TokenStream> {
    syn::parse_str::<View>(source)?.expand(&quote!(::renamed))
}

#[test]
fn cache_inference_excludes_positioned_hidden_and_variant_roots() {
    for classes in [
        "absolute left-4 top-4 w-40 h-10",
        "relative w-40 h-10",
        "-left-4 w-40 h-10",
        "inset-0 w-40 h-10",
        "hidden w-40 h-10",
        "hover:w-20 w-40 h-10",
    ] {
        let view = syn::parse_str::<View>(&format!("<div class={classes:?} />")).unwrap();

        assert!(view.validate_cache_root().is_err(), "{classes}");
        assert!(
            view.cache_style(&quote!(::renamed)).unwrap().is_none(),
            "{classes}"
        );
    }

    for classes in ["w-40 h-10", "w-full h-full", "size-10"] {
        let view = syn::parse_str::<View>(&format!("<div class={classes:?} />")).unwrap();

        assert!(view.validate_cache_root().is_ok(), "{classes}");
        assert!(
            view.cache_style(&quote!(::renamed)).unwrap().is_some(),
            "{classes}"
        );
    }

    let view = syn::parse_str::<View>("<div/>").unwrap();

    assert!(
        view.validate_cache_root().is_ok(),
        "an override may supply missing dimensions"
    );
}

#[test]
fn accepts_nested_markup_and_rust_control_flow() {
    let expanded = expand(
        r#"
        <section id="root" style={|s| s.p_4()}>
            <h1>"Title"</h1>
            if let Some(value) = selected {
                <p>{value}</p>
            } else if count < 2 {
                "Small"
            } else {
                for (index, row) in rows.iter().enumerate() {
                    <div id={("row", index)}><span>{row.clone()}</span></div>
                }
            }
            <img src={source()} alt="Preview" />
            <button on:click={cx.listener(|this, _, _, cx| this.save(cx))}>"Save"</button>
        </section>
    "#,
    )
    .expect("valid markup");

    syn::parse2::<syn::Expr>(expanded).expect("expands to one Rust expression");
}

#[test]
fn reports_bad_markup_at_compile_time() {
    let cases = [
        ("", "expected `<`"),
        ("<div>", "missing closing </div>"),
        ("<div></span>", "expected closing </div>"),
        ("<div/><p/>", "exactly one root"),
        ("<video/>", "unsupported view element <video>"),
        ("<input/>", "<input> is portable vocabulary"),
        ("<div id=\"a\" id=\"b\"/>", "duplicate attribute `id`"),
        ("<div title=\"x\"/>", "unsupported attribute `title`"),
        ("<div tabindex=0/>", "quoted strings or {Rust expressions}"),
        ("<div class={classes}/>", "literal utility string"),
        (
            "<div class=\"unknown-utility\"/>",
            "unsupported utility class `unknown-utility`",
        ),
        ("<img alt=\"x\"/>", "img requires src"),
        ("<img src=\"x\"/>", "img requires alt"),
        (
            "<img src=\"x\" alt=\"x\">\"bad\"</img>",
            "img cannot have children",
        ),
        (
            "<div>for x in xs { <p>{x}</p> }</div>",
            "explicit stable id",
        ),
        (
            "<div>for x in xs { if x { <p/> } }</div>",
            "explicit stable id",
        ),
        (
            "<div>for x in xs { if x { <p id={x}/> } else { <p/> } }</div>",
            "explicit stable id",
        ),
        (
            "<div>for x in xs { \"text\" }</div>",
            "element wrapper with an explicit stable id",
        ),
        (
            "<div>for x in xs { {x} }</div>",
            "element wrapper with an explicit stable id",
        ),
    ];

    for (source, expected) in cases {
        let error = expand(source).expect_err(source).to_string();

        assert!(
            error.contains(expected),
            "{source}: expected {expected:?}, got {error:?}"
        );
    }
}

#[test]
fn empty_branches_and_nested_loops_expand_to_valid_rust() {
    let expanded = expand(
        r#"
        <div>
            if visible {} else if other {} else {}
            for outer in rows {
                if outer.enabled {
                    <div id={outer.id}>
                        for inner in outer.children {
                            <p id={inner.id}>{inner.name}</p>
                        }
                    </div>
                }
            }
        </div>
    "#,
    )
    .expect("valid control flow");

    syn::parse2::<syn::Expr>(expanded).expect("valid Rust expression");
}

#[test]
fn retained_views_and_handles_require_borrowed_owned_state() {
    for source in [
        "<view entity={&self.editor}/>",
        "<view entity={&editors[index]}/>",
        "<div focus={&self.focus} scroll={&self.scroll}><view entity={&self.editor}/></div>",
        "<div>for row in rows { <view entity={&row.editor}/> }</div>",
    ] {
        let expanded = expand(source).expect(source);

        syn::parse2::<syn::Expr>(expanded).expect("one expression");
    }

    for (source, expected) in [
        ("<view/>", "requires entity"),
        (
            "<view entity={&cx.new(|_| Editor::new())}/>",
            "construct it once outside render",
        ),
        (
            "<view entity={self.editor.clone()}/>",
            "must borrow stored state",
        ),
        (
            "<view entity={&self.editor} class=\"p-4\"/>",
            "accepts only entity",
        ),
        (
            "<view entity={&self.editor}>\"child\"</view>",
            "cannot have children",
        ),
        (
            "<div focus={&cx.focus_handle()}/>",
            "construct it once outside render",
        ),
        (
            "<div scroll={&ScrollHandle::new()}/>",
            "construct it once outside render",
        ),
    ] {
        assert!(
            expand(source)
                .expect_err(source)
                .to_string()
                .contains(expected),
            "{source}"
        );
    }
}

#[test]
fn keyboard_attributes_and_namespaced_actions_expand_to_typed_rust() {
    let expanded = expand(
        r#"
        <section key-context="Editor" focus={&self.focus} tab-navigation={true}
            on:Save={cx.listener(Self::save)}
            on:crate::actions::Cancel={cx.listener(Self::cancel)}>
            <button disabled={self.busy} tabindex={-1} focus={&self.save_focus}
                aria-keyshortcuts="Control+S" on:click={|_, _, _| {}}>"Save"</button>
            <div role={Role::Status}/>
        </section>
    "#,
    )
    .expect("keyboard syntax");

    syn::parse2::<syn::Expr>(expanded).expect("typed Rust expression");

    for (source, expected) in [
        (
            "<div disabled={true}/>",
            "disabled is supported only on button",
        ),
        (
            "<div on:Save={a} on:Save={b}/>",
            "duplicate attribute `on:Save`",
        ),
        ("<div onclick:Save={a}/>", "typed actions use on:Action"),
        ("<div on:={a}/>", "expected identifier"),
        ("<div on:Save-extra={a}/>", "requires a value"),
        (
            "<img src=\"icon.png\" alt=\"Icon\" role={Role::Button}/>",
            "this attribute requires a container or button",
        ),
    ] {
        assert!(
            expand(source)
                .expect_err(source)
                .to_string()
                .contains(expected),
            "{source}"
        );
    }
}

#[test]
fn component_paths_properties_and_children_expand_to_typed_rust() {
    for source in [
        "<Badge id={id} label={label} highlighted={true}/>",
        "<ui::Card id={id} header={header} footer={None}>\"Body\"</ui::Card>",
        "<::ui::Card id={id}></::ui::Card>",
        "<crate::Panel children={children}/>",
        "<Panel>if visible { <Badge label={label}/> } for id in ids { <Badge id={id}/> }</Panel>",
    ] {
        let expanded = expand(source).expect(source);

        syn::parse2::<syn::Expr>(expanded).expect("one component expression");
    }

    for (source, expected) in [
        ("<ui::Card></Card>", "expected closing </ui::Card>"),
        ("<Card>", "missing closing </Card>"),
        ("<Card children={children}></Card>", "not both"),
        ("<Badge aria-label=\"Label\"/>", "Rust field names"),
        ("<Badge on:Save={handler}/>", "Rust field names"),
        (
            "<Panel>for id in ids { <Badge/> }</Panel>",
            "explicit stable id",
        ),
        ("<Card label={a} label={b}/>", "duplicate attribute `label`"),
    ] {
        if cfg!(feature = "reactive") && expected == "Rust field names" {
            syn::parse2::<syn::Expr>(expand(source).expect(source)).expect("builder property");
            continue;
        }

        let error = expand(source).expect_err(source).to_string();

        assert!(error.contains(expected), "{source}: {error}");
    }
}

#[test]
fn paragraphs_compose_inline_content_and_reject_layout_or_interactive_children() {
    for source in [
        "<p wrap={true} max-lines={3} ellipsis={true}>\"Hello \"<strong>{name}</strong><br/><em>\"Again\"</em></p>",
        "<p><span class=\"font-bold italic underline\" font-family=\"monospace\" style={highlight}>\"Text\"</span></p>",
        "<p>for (index, label) in labels { if index > 0 { \", \" } <span>{label}</span> }</p>",
        "<p>if let Some(value) = selected { <em>{value}</em> } else { \"None\" }</p>",
        "<p/>",
    ] {
        let expanded = expand(source).expect(source);

        syn::parse2::<syn::Expr>(expanded).expect("one paragraph expression");
    }

    for (source, expected) in [
        ("<p><div/></p>", "place layout elements"),
        ("<p><Card/></p>", "place layout elements"),
        ("<p><a>\"Link\"</a></p>", "a requires href"),
        ("<p><span id=\"inline\">\"Text\"</span></p>", "inline IDs"),
        (
            "<p><span class=\"text-xl\">\"Text\"</span></p>",
            "unsupported inline text utility",
        ),
        ("<p><span class={classes}/></p>", "literal text utility"),
        ("<p><br class=\"p-2\"/></p>", "br accepts no attributes"),
        ("<p><br>\"Text\"</br></p>", "br accepts no attributes"),
        ("<section wrap={true}/>", "unsupported attribute `wrap`"),
        ("<strong>\"Text\"</strong>", "unsupported view element"),
    ] {
        let error = expand(source).expect_err(source).to_string();

        assert!(error.contains(expected), "{source}: {error}");
    }
}

#[test]
fn inline_loop_links_require_explicit_ids() {
    for source in [
        r#"<p>for item in items { <a href="/">"Home"</a> }</p>"#,
        r#"<h2>for item in items { <strong>if visible { match item { _ => { <a href="/">"Home"</a> } } }</strong> }</h2>"#,
    ] {
        let error = expand(source).expect_err(source);

        assert!(
            error
                .to_string()
                .contains("inline <a> in a for loop requires an explicit stable id")
        );
    }

    for source in [
        r#"<p>for item in items { <span><a id={item.id} href="/">"Home"</a></span> }</p>"#,
        r#"<p>for label in labels { {label} } <a href="/">"Home"</a></p>"#,
        r#"<div>for item in items { <p id={item.id}><a href="/">"Home"</a></p> }</div>"#,
    ] {
        let expanded = expand(source).expect(source);

        syn::parse2::<syn::Expr>(expanded).expect("one view expression");
    }
}

#[test]
fn expansion_snapshots() {
    let mut fixtures = vec![
        ("containers", r#"<section id="root" class="flex flex-col"><div/><span>{label}</span></section>"#.to_owned()),
        ("paragraph", r#"<p wrap={true} ellipsis={true} max-lines={2}>"Hi "<strong>{name}</strong><em>"!"</em><br/><span class="underline" style={highlight}>"More"</span></p>"#.to_owned()),
        ("headings", r#"<div><h1>"Title"</h1><h2>"Count: "{count.to_string()}</h2><h3/><h4/><h5/><h6/></div>"#.to_owned()),
        ("button", r#"<button disabled={busy} focus={&self.focus} tabindex={-1} on:click={handler} style={style}>"Save"</button>"#.to_owned()),
        ("image", r#"<img id="preview" src={path} alt="Preview" style={style}/>"#.to_owned()),
        ("entity", r#"<view entity={&self.editor}/>"#.to_owned()),
        ("component", r#"<ui::Badge id={id} label={label} highlighted={true}/>"#.to_owned()),
        ("slots", r#"<Card id={id} header={header} footer={None}><p>"Body"</p>{widget}</Card>"#.to_owned()),
        ("branches", r#"<div>if let Some(value) = selected { <p>{value}</p> } else if busy { "Loading" } else { <span/> }</div>"#.to_owned()),
        ("loops", r#"<ul>for row in rows { if row.visible { <li id={row.id}>{row.label}</li> } }</ul>"#.to_owned()),
        ("actions", r#"<section key-context="Editor" on:Save={save} on:crate::actions::Cancel={cancel}><button on:click={click}>"Save"</button></section>"#.to_owned()),
        ("syntax", r#"<Card {id} compact {..Default::default()}><p ellipsis>match value { Some(text) if !text.is_empty() => { <strong>{text}</strong> } _ => { "Empty" } }</p></Card>"#.to_owned()),
        ("semantic_elements", r#"<main><nav/><header/><article/><aside/><footer/><hr/><svg path="icons/search.svg" aria-label="Search" class="size-4"/></main>"#.to_owned()),
        ("events", r#"<div on:click={handler} on:key-down={handler} on:key-up={handler} on:mouse-move={handler} on:mouse-down={handler} on:mouse-up={handler} on:right-mouse-down={handler} on:right-mouse-up={handler} on:middle-mouse-down={handler} on:middle-mouse-up={handler} on:any-mouse-down={handler} on:mouse-down-out={handler} on:mouse-up-out={handler} on:hover={handler} on:scroll-wheel={handler} on:drop={handler} on:drag={(value, constructor)} tooltip={help}/>"#.to_owned()),
        ("conditional_classes", r#"<div class="relative" class:shrink-0={fixed} class:font-bold={selected}/>"#.to_owned()),
        ("navigation", r#"<section focus={&self.focus} scroll={&self.scroll} tab-navigation={true}><button tabindex={0}/></section>"#.to_owned()),
        ("variants", r#"<div class="p-4 group/card hover:bg-[#fff] hover:opacity-50 focus-visible:border-2 group-hover/card:text-[#000]" class:hover:font-bold={selected} style={|s| s.rounded_md()}/>"#.to_owned()),
        ("disabled_classes", r#"<button disabled={busy} class="disabled:opacity-35 opacity-100" class:disabled:font-bold={selected}/>"#.to_owned()),
        ("theme", r#"<div class="bg-surface text-body hover:bg-hover border-line font-ui rounded-control"><p><span class="text-ink font-ui">Themed</span></p></div>"#.to_owned()),
        ("class_if", r#"<div class={if selected { "p-4 hover:opacity-50" } else { "p-2 hover:opacity-100" }}/>"#.to_owned()),
        ("class_if_let", r#"<div class={if let Some(_) = value { "font-bold" }}/>"#.to_owned()),
        ("class_match", r#"<div class={match value { Some(_) if active => "p-4 hover:opacity-50", Option::None => "p-0", _ => "p-2" }}/>"#.to_owned()),
    ];

    let mut utilities = "flex block grid hidden flex-col flex-row flex-wrap flex-1 items-start items-center items-end justify-start justify-center justify-end justify-between w-full h-full size-full min-w-0 min-h-0 overflow-hidden overflow-scroll overflow-x-scroll overflow-y-scroll rounded rounded-none rounded-sm rounded-md rounded-lg rounded-xl rounded-full border border-0 border-1 border-2 shadow-sm shadow-md shadow-lg cursor-pointer text-xs text-sm text-base text-lg text-xl text-2xl text-3xl text-left text-center text-right font-normal font-medium font-semibold font-bold".to_owned();

    for columns in 1..=12 {
        utilities.push_str(&format!(" grid-cols-{columns}"));
    }

    for prefix in [
        "p", "px", "py", "pt", "pb", "pl", "pr", "m", "mx", "my", "mt", "mb", "ml", "mr", "gap",
    ] {
        for scale in [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32] {
            utilities.push_str(&format!(" {prefix}-{scale}"));
        }
    }

    fixtures.push(("utilities", format!("<div class={utilities:?}/>")));
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/view/snapshots");

    for (name, source) in fixtures {
        let expanded = expand(&source).expect(name).to_string() + "\n";
        let mut path = directory.join(format!("{name}.txt"));

        if cfg!(feature = "reactive") {
            let reactive = directory.join(format!("{name}.reactive.txt"));

            if reactive.exists()
                || (std::env::var_os("RAKE_UPDATE_SNAPSHOTS").is_some()
                    && std::fs::read_to_string(&path).expect("base snapshot exists") != expanded)
            {
                path = reactive;
            }
        }

        if std::env::var_os("RAKE_UPDATE_SNAPSHOTS").is_some() {
            std::fs::write(&path, &expanded).expect("write snapshot");
        }

        assert_eq!(
            std::fs::read_to_string(path).expect("snapshot exists"),
            expanded,
            "snapshot {name}; review changes before running RAKE_UPDATE_SNAPSHOTS=1"
        );
    }
}

#[test]
fn collects_independent_errors_and_recovers_attribute_boundaries() {
    let error = expand(r#"<div class=42 title="invalid"><img src="icon.png"/></div>"#).unwrap_err();

    let errors = error
        .into_iter()
        .map(|error| error.to_string())
        .collect::<Vec<_>>();

    assert_eq!(errors.len(), 3);
    assert!(errors[0].contains("quoted strings"));
    assert!(errors[1].contains("unsupported attribute `title`"));
    assert!(errors[2].contains("img requires alt"));
}

#[test]
fn documented_utilities_match_the_checked_table() {
    use super::classes::{FIXED, PREFIXES, SCALES};

    let docs = include_str!("../../../../docs/view.md");

    let list = docs
        .split("<!-- view-utilities:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- view-utilities:end -->")
        .next()
        .unwrap();

    let names = list
        .split('`')
        .enumerate()
        .filter_map(|(index, value)| (index % 2 == 1).then_some(value))
        .collect::<Vec<_>>();

    for (utility, _) in FIXED {
        assert!(
            names.contains(utility),
            "missing documented utility {utility}"
        );
    }

    for prefix in PREFIXES {
        assert!(names.contains(&format!("{prefix}-N").as_str()));
    }

    for name in names {
        let utilities = if name == "grid-cols-N" {
            (1..=12)
                .map(|n| format!("grid-cols-{n}"))
                .collect::<Vec<_>>()
        } else if let Some(prefix) = name.strip_suffix("-N") {
            SCALES.iter().map(|n| format!("{prefix}-{n}")).collect()
        } else {
            vec![name.to_owned()]
        };

        for utility in utilities {
            let tag = if utility.starts_with("disabled:") {
                "button"
            } else {
                "div"
            };

            expand(&format!("<{tag} class={utility:?}/>")).expect(&utility);
        }
    }
}

#[test]
fn final_emission_errors_keep_previously_collected_diagnostics() {
    let mut diagnostics = super::Diagnostics::default();

    diagnostics.push(syn::Error::new(
        proc_macro2::Span::call_site(),
        "recovery error",
    ));
    let result = diagnostics.finish(Err(syn::Error::new(
        proc_macro2::Span::call_site(),
        "emission error",
    )));

    let messages = result
        .unwrap_err()
        .into_iter()
        .map(|error| error.to_string())
        .collect::<Vec<_>>();

    assert_eq!(messages, ["recovery error", "emission error"]);
}

#[test]
fn variant_conflicts_keep_recovered_errors_and_merge_one_call() {
    let expanded =
        expand("<div class=\"hover:opacity-50 hover:border-2\" class:hover:font-bold={selected}/>")
            .expect("merged hover")
            .to_string();

    assert_eq!(expanded.matches(". hover (").count(), 1);
    assert!(expanded.contains("if __rake_class_cond"));
    let errors = expand("<div class=\"hover:opacity-50\" class:unknown={true} style={|s| s.hover(|s| s.opacity(1.))}/>")
        .expect_err("independent and emission errors").into_iter().map(|error| error.to_string()).collect::<Vec<_>>();

    assert_eq!(errors.len(), 2);
    assert!(errors[0].contains("unknown"));
    assert!(errors[1].contains("both set GPUI's single hover style"));
}

#[test]
fn arbitrary_classes_report_every_bad_value_and_reject_inline_sizes() {
    let errors = expand("<div class=\"w-[320] bg-[#ggg] -p-2 w-1/0 opacity-[1.2]\"/>")
        .expect_err("invalid values")
        .into_iter()
        .count();

    assert_eq!(errors, 5);

    for source in [
        "<p><span class=\"text-[11px]\"/></p>",
        "<p><span class=\"leading-[20px]\"/></p>",
    ] {
        assert!(
            expand(source)
                .expect_err(source)
                .to_string()
                .contains("belong on p")
        );
    }

    assert_eq!(
        expand("<p><span class=\"text-[#badhex] font-[]\"/></p>")
            .expect_err("invalid inline values")
            .into_iter()
            .count(),
        2
    );

    for source in ["<div class=\"-mx-[-4px]\"/>", "<div class=\"-mt-[-5px]\"/>"] {
        assert!(
            expand(source)
                .expect_err("two negative signs")
                .to_string()
                .contains("use only one negative sign")
        );
    }

    assert!(expand("<div class=\"rounded-[50%]\"/>").is_err());
}

#[test]
fn unquoted_text_preserves_punctuation_and_normalizes_source_whitespace() {
    for (source, expected) in [
        ("<p>Save changes</p>", vec!["Save changes"]),
        (
            "<p>Hello, <strong>{name}</strong>!</p>",
            vec!["Hello, ", "!"],
        ),
        ("<p>Hello {name} world!</p>", vec!["Hello ", " world!"]),
        ("<p>\n    Hello,\n      world!\n</p>", vec!["Hello, world!"]),
        (
            "<p>Use if, for and match here.</p>",
            vec!["Use if, for and match here."],
        ),
        ("<p>for everyone</p>", vec!["for everyone"]),
        ("<p>1 + 2 = 3; a-b/c.</p>", vec!["1 + 2 = 3; a-b/c."]),
        (
            "<p>Hello (world!), items[0].</p>",
            vec!["Hello (world!), items[0]."],
        ),
        ("<p>你好 世界</p>", vec!["你好 世界"]),
        ("<p>Hello /* comment */ world</p>", vec!["Hello world"]),
        ("<p>\" exact   spacing \"</p>", vec![" exact   spacing "]),
    ] {
        let view = syn::parse_str::<View>(source).expect(source);

        let texts = view
            .0
            .children
            .iter()
            .filter_map(|node| match node {
                super::Node::Text(text) => Some(text.value()),
                _ => None,
            })
            .collect::<Vec<_>>();

        assert_eq!(texts, expected, "{source}");
        syn::parse2::<syn::Expr>(view.expand(&quote!(::renamed)).expect(source))
            .expect("one Rust expression");
    }

    let view = syn::parse2::<View>(quote!(<p>Hello world!</p>)).expect("synthesized tokens");

    let super::Node::Text(text) = &view.0.children[0] else {
        panic!("expected text");
    };

    assert_eq!(text.value(), "Hello world!");
}

#[test]
fn markup_properties_recover_nested_errors_and_require_one_component_slot_root() {
    let expanded = expand("<Card header={<h2>Profile</h2>}><p>Account details</p></Card>")
        .expect("markup slot");

    syn::parse2::<syn::Expr>(expanded).expect("one Rust expression");

    for source in [
        "<Card header={<T as Trait>::header()}/>",
        "<div role={<T as Trait>::role()}/>",
    ] {
        syn::parse2::<syn::Expr>(expand(source).expect(source))
            .expect("qualified Rust paths remain expressions");
    }

    for (source, expected) in [
        ("<div style={<p>Wrong</p>}/>", "only on components"),
        ("<Card header={<h2/><p/>}/>", "exactly one root element"),
        ("<Card header={<h2></p>}/>", "expected closing </h2>"),
        ("<Card header={<p><div/></p>}/>", "place layout elements"),
        ("<Card header={<img/>}/>", "img requires src"),
    ] {
        let errors = expand(source)
            .expect_err(source)
            .into_iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>();

        assert!(
            errors.iter().any(|error| error.contains(expected)),
            "{source}: {errors:?}"
        );
    }

    let errors = expand("<Card header={<img/>} footer={<svg/>}/>")
        .expect_err("independent slot diagnostics")
        .into_iter()
        .map(|error| error.to_string())
        .collect::<Vec<_>>();

    assert_eq!(
        errors,
        [
            "img requires src",
            "img requires alt text",
            "svg requires path"
        ]
    );
}

#[test]
fn numeric_border_widths_use_pixels() {
    for (class, expected) in [
        ("border-3", ". border (:: renamed :: gpui :: px (3f32))"),
        (
            "border-t-1.5",
            ". border_t (:: renamed :: gpui :: px (1.5f32))",
        ),
    ] {
        let expanded = expand(&format!("<div class={class:?}/>"))
            .expect("numeric border")
            .to_string();

        assert!(expanded.contains(expected), "{class}: {expanded}");
    }
}

#[test]
fn class_patterns_accept_bare_uppercase_names_and_reject_bindings() {
    for pattern in ["None", "Ready", "READY"] {
        expand(&format!(
            "<div class={{if let {pattern} = value {{ \"p-1\" }}}}/>"
        ))
        .expect("unit variant or constant");
    }

    for pattern in ["value", "ref Ready", "mut Ready", "Ready @ _"] {
        assert!(
            expand(&format!(
                "<div class={{if let {pattern} = value {{ \"p-1\" }}}}/>"
            ))
            .expect_err("binding")
            .to_string()
            .contains("class patterns cannot bind variables")
        );
    }
}

#[test]
fn let_chain_patterns_follow_the_binding_restriction() {
    let error =
        expand(r#"<div class={if ready && let Some(value) = selected { "p-1" } else { "p-2" }}/>"#)
            .expect_err("chain binding");

    assert!(
        error
            .to_string()
            .contains("class patterns cannot bind variables")
    );
}

#[test]
fn conditional_negative_utilities_accept_a_variant_prefix() {
    let expanded = expand(r#"<div class:-mt-1={enabled} class:hover:-mt-1={enabled} class:hover:-mx-[4px]={enabled}/>"#)
        .expect("conditional negative classes").to_string().replace(' ', "");

    assert_eq!(
        expanded
            .matches(".mt(::renamed::gpui::rems(-0.25f32))")
            .count(),
        2
    );
    assert!(expanded.contains(".mx(::renamed::gpui::px(-4f32))"));
    assert_eq!(expanded.matches(".hover(").count(), 1);

    for source in [
        "<div class:hover/-mt-1={enabled}/>",
        "<div class:mt--1={enabled}/>",
    ] {
        assert!(expand(source).is_err(), "{source}");
    }
}

#[test]
fn signed_bracket_values_explain_where_negatives_belong() {
    let errors = expand(r#"<div class="mt-[-5px] w-[-5px]"/>"#)
        .expect_err("signed bracket values")
        .into_iter()
        .map(|error| error.to_string())
        .collect::<Vec<_>>();

    assert_eq!(
        errors,
        [
            "1st class `mt-[-5px]`: write negative values with a leading `-`, such as `-mt-[5px]`",
            "2nd class `w-[-5px]`: negative values are supported only for margins and inset",
        ]
    );
    assert!(
        expand(r#"<div class="w-[+5px]"/>"#)
            .expect_err("signed width")
            .to_string()
            .contains("negative values are supported only for margins and inset")
    );
    let expanded = expand(r#"<div class="-mt-[5px]"/>"#)
        .expect("negative margin")
        .to_string()
        .replace(' ', "");

    assert!(expanded.contains(".mt(::renamed::gpui::px(-5f32))"));
}

#[test]
fn only_the_root_retains_layout_for_nested_elements_and_markup_properties() {
    use super::{AttributeValue, Element, Node};

    fn check(element: &Element) {
        assert!(
            element.layout.children.is_empty(),
            "nested layout was copied into the semantic tree"
        );

        for attribute in &element.attributes {
            if let AttributeValue::Markup(child) = &attribute.value {
                check(child);
            }
        }

        for child in &element.children {
            if let Node::Element(child) = child {
                check(child);
            }
        }
    }

    let view: View = syn::parse_str(
        "<Panel heading={<h1><strong>Title</strong></h1>}><div><span>Body</span></div></Panel>",
    )
    .unwrap();

    let layout = view.layout().unwrap();

    assert!(!layout.children.is_empty());

    for attribute in &view.root().attributes {
        if let AttributeValue::Markup(child) = &attribute.value {
            check(child);
        }
    }

    for child in &view.root().children {
        if let Node::Element(child) = child {
            check(child);
        }
    }
}

#[test]
fn file_drag_over_classes_merge_with_the_external_paths_payload() {
    let expanded =
        expand(r#"<div class="drag-over:opacity-50" class:drag-over:border-2={selected}/>"#)
            .expect("file drag classes")
            .to_string()
            .replace(' ', "");

    assert_eq!(expanded.matches(".drag_over::<").count(), 1);
    assert!(expanded.contains("renamed::gpui::ExternalPaths>"));
    assert!(expanded.contains(".opacity(0.5"));
    assert!(expanded.contains(".border_2()"));
}

#[test]
fn preserves_explicit_translation_and_lowers_message_key() {
    let output = expand(
        r#"<button aria-label={label.clone()} message-key="inbox-count">
            {rake::t!(cx, "inbox-count", count = n)}
        </button>"#,
    )
    .unwrap();

    let tokens = output.to_string();

    syn::parse2::<syn::Expr>(output).unwrap();
    assert!(
        tokens.contains(r#"rake :: t ! (cx , "inbox-count" , count = n)"#),
        "{tokens}"
    );
    assert!(
        tokens.contains(r#". message_key ("inbox-count")"#),
        "{tokens}"
    );
    assert!(expand(r#"<button message-key="inbox.count"/>"#).is_err());
    assert!(expand(r#"<button message-key={dynamic_key}/>"#).is_err());
}

#[test]
fn links_and_selectable_text_expand() {
    for source in [
        r#"<p select-text>Before <strong>bold</strong> <a id="route-link" href="/notes/1" aria-label="A route">a route</a></p>"#,
        r#"<h1 class="select-text">Heading</h1>"#,
        r#"<a href="https://example.org">External</a>"#,
    ] {
        syn::parse2::<syn::Expr>(expand(source).expect("link markup")).expect("valid Rust");
    }

    assert!(expand(r#"<a>missing href</a>"#).is_err());
}

#[cfg(feature = "reactive")]
#[test]
fn links_preserve_reactive_text_and_labels() {
    for source in [
        r#"<a href="/notes/1" aria-label={label}>{text}</a>"#,
        r#"<p select-text><a href="/notes/1" aria-label={label}>{text}</a></p>"#,
    ] {
        let mut view = syn::parse_str::<View>(source).unwrap();

        view.use_reactive_context(&syn::parse_quote!(cx));
        let expanded = view.expand(&quote!(::renamed)).unwrap();

        syn::parse2::<syn::Expr>(expanded.clone()).expect("valid Rust");

        let expanded = expanded.to_string();

        assert!(expanded.contains("ParagraphTextValue :: resolve_text"));
        assert!(expanded.contains("resolve_into (label"));
    }
}

fn expand_portable(source: &str) -> syn::Result<proc_macro2::TokenStream> {
    syn::parse_str::<View>(source)?.expand_portable(&quote!(::rake), &quote!(B))
}

#[test]
fn portable_selectors_parse_and_expand() {
    let gpui = syn::parse_str::<View>("gpui cx => <div/>").unwrap();

    assert!(gpui.has_explicit_gpui_backend());
    assert!(!gpui.has_explicit_portable_backend());
    assert!(!gpui.has_explicit_zgx_backend());

    let portable = syn::parse_str::<View>("portable cx => <div/>").unwrap();

    assert!(portable.has_explicit_portable_backend());
    assert!(!portable.has_explicit_gpui_backend());

    let expanded = portable
        .expand_portable(&quote!(::rake), &quote!(B))
        .expect("portable markup lowers");

    syn::parse2::<syn::Expr>(expanded).expect("expands to one Rust expression");
}

#[test]
fn portable_component_tag_lowers_to_self_scoped_instantiation() {
    let expanded =
        expand_portable(r#"cx => <Card title="Hi" count={rows.len()}><p>"body"</p></Card>"#)
            .expect("component tag lowers");

    let text = expanded.to_string();

    assert!(text.contains("CardProps"), "{text}");
    assert!(text.contains("instantiate"), "{text}");
    assert!(text.contains("new_with_children"), "{text}");
    // `instantiate` scopes the instance itself; the tag lowering stays flat.
    assert!(!text.contains("scope"), "{text}");
    assert!(!text.contains("occurrence"), "{text}");

    syn::parse2::<syn::Expr>(expanded).expect("expands to one Rust expression");
}

#[test]
fn portable_component_tag_without_children_uses_plain_new() {
    let expanded = expand_portable(r#"cx => <Card title="Hi"/>"#).expect("component tag lowers");
    let text = expanded.to_string();

    assert!(text.contains("instantiate"), "{text}");
    assert!(!text.contains("new_with_children"), "{text}");
}

#[test]
fn portable_component_tag_rejects_generic_arguments() {
    // Tag paths cannot carry generic arguments; both spellings fail parsing
    // before lowering, and `component` keeps a defensive check regardless.
    assert!(syn::parse_str::<View>(r#"cx => <Card::<B> title="x"/>"#).is_err());
    assert!(syn::parse_str::<View>(r#"cx => <Card<B> title="x"/>"#).is_err());
}

#[test]
fn portable_component_tag_rejects_children_attr_and_markup() {
    let error = expand_portable(r#"cx => <Card children={kids}><p>"x"</p></Card>"#)
        .expect_err("conflicting children rejected");

    assert!(
        error
            .to_string()
            .contains("children attribute or nested markup"),
        "{error}"
    );
}

#[test]
fn portable_component_tag_rejects_unsupported_events() {
    let error = expand_portable(r#"cx => <Card on:custom={handler}/>"#)
        .expect_err("unsupported event rejected");

    assert!(
        error
            .to_string()
            .contains("unsupported portable component event"),
        "{error}"
    );
}

#[test]
fn portable_keyed_component_row_skips_id_prop() {
    let expanded = expand_portable(
        r#"cx => <ul>for row in rows { <Card id={row.id} title={row.name}/> }</ul>"#,
    )
    .expect("keyed component row lowers");

    let text = expanded.to_string();

    assert!(text.contains("keyed"), "{text}");
    assert!(text.contains("instantiate"), "{text}");

    syn::parse2::<syn::Expr>(expanded).expect("expands to one Rust expression");
}

#[test]
fn dbg_portable_interp_expansion() {
    let expanded = expand_portable(
        r#"cx => <div>{probe_text(&probe, values.iter().map(|value| value.get(cx)).sum::<i32>())}</div>"#,
    )
    .expect("lower");

    println!("{}", expanded);
}

fn expand_gpui(source: &str) -> syn::Result<String> {
    let expanded = syn::parse_str::<View>(source)?.expand_gpui(&quote!(::renamed))?;

    syn::parse2::<syn::Expr>(expanded.clone()).expect("expands to one Rust expression");

    Ok(expanded.to_string())
}

#[test]
fn gpui_selector_builds_elements_inline_with_hooks() {
    let text = expand_gpui(
        r#"setup => <div gpui:key-context="Counter" gpui:on-key-down={cx.listener(Self::key)}>
            for row in &self.rows {
                <button id={row.id} on:click={move |cx| {}}>"Pick"</button>
            }
        </div>"#,
    )
    .expect("markup lowers");

    assert!(text.contains("gpui_key_context"), "{text}");
    assert!(text.contains("on_key_down"), "{text}");
    assert!(text.contains("setup . scope"), "{text}");
    // Nothing is deferred, so render borrows stay usable.
    assert!(!text.contains("keyed"), "{text}");
    assert!(!text.contains("conditional"), "{text}");
}

#[test]
fn gpui_selector_diagnostics_name_the_problem() {
    for (source, expected) in [
        ("setup => <div gpui:nope={1}/>", "unknown `gpui:nope` hook"),
        (
            "setup => <div on:pointer-enter={enter} gpui:on-hover={hover}/>",
            "cannot share an element",
        ),
        (
            "setup => <button>\"Go\"</button>",
            "buttons require on:click or gpui:on-click",
        ),
        (
            "setup => <div>for row in rows { <p>{row}</p> }</div>",
            "keyed rows require a stable id expression",
        ),
        ("setup => <Card gpui:tooltip={hint}/>", "not component tags"),
    ] {
        let error = expand_gpui(source).expect_err(source);

        assert!(error.to_string().contains(expected), "{source}: {error}");
    }
}

#[test]
fn gpui_hooks_are_rejected_outside_a_gpui_render() {
    let source = r#"cx => <div gpui:key-context="Counter"/>"#;

    let generic = expand_portable(source).expect_err("generic markup rejects hooks");

    assert!(
        generic.to_string().contains("view!(gpui setup"),
        "{generic}"
    );

    let plain = expand(source).expect_err("plain view! rejects hooks");

    assert!(
        plain.to_string().contains("without the gpui: prefix"),
        "{plain}"
    );
}

#[test]
fn portable_roles_names_and_states_lower_into_semantics() {
    let text = expand_portable(
        r#"cx => <div>
            <label id="wifi">"Wi-Fi"</label>
            <div role="switch" aria-labelledby="wifi" aria-checked={on.get(cx)} disabled={true}
                class="focus-ring disabled:text-ink-muted hover:bg-surface" on:click={flip}>"On"</div>
            <button aria-label={name.get(cx)} aria-expanded={open} on:click={toggle}>"More"</button>
        </div>"#,
    )
    .expect("semantics lower")
    .to_string()
    .replace(' ', "");

    assert!(text.contains("Role::Switch"), "{text}");
    assert!(text.contains(r#"String::from("Wi-Fi")"#), "{text}");
    assert!(text.contains("Bound::computed"), "{text}");
    assert!(text.contains("Bound::Fixed(true)"), "{text}");
}

#[test]
fn portable_semantics_diagnostics_name_the_problem() {
    for (source, expected) in [
        (
            r#"cx => <div role="wizard"/>"#,
            "unknown portable role `wizard`",
        ),
        (
            r#"cx => <div aria-labelledby="missing"/>"#,
            "needs one element with id=\"missing\"",
        ),
        (
            r#"cx => <div><span id="a">"x"</span><span id="a">"y"</span><p aria-labelledby="a"/></div>"#,
            "needs one element with id=\"a\"",
        ),
        (
            r#"cx => <button style={big} on:click={go}>"Go"</button>"#,
            "GPUI style closures are not portable",
        ),
    ] {
        let error = expand_portable(source).expect_err(source);

        assert!(error.to_string().contains(expected), "{source}: {error}");
    }
}
