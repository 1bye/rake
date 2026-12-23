//! Backend lowering from the shared view tree to zgx compose views.

use super::{Attribute, AttributeValue, Element, ElementKind, MatchArm, Node, View};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::{Expr, Lit, LitStr, Pat, spanned::Spanned};

impl View {
    /// Lowers one parsed view to a concrete zgx compose view expression.
    ///
    /// # Errors
    /// Returns a compile error for unsupported zgx constructs or invalid shared syntax.
    pub fn expand_zgx(&self, zgx: &TokenStream) -> syn::Result<TokenStream> {
        self.validate_recovered()?;

        if self.has_context_prefix() {
            return Err(syn::Error::new(
                Span::call_site(),
                "zgx view lowering does not support a reactive-context prefix; clone zgx signals before the macro and use reactive expressions directly",
            ));
        }

        let root = lower_element(self.root(), zgx)?;

        Ok(quote!({
            use #zgx::zgx::style::Styled as _;
            #root
        }))
    }
}

fn lower_element(element: &Element, rake: &TokenStream) -> syn::Result<TokenStream> {
    lower_element_with_key(element, rake, None)
}

fn lower_element_with_key(
    element: &Element,
    rake: &TokenStream,
    key_override: Option<&syn::Ident>,
) -> syn::Result<TokenStream> {
    if element.kind() == ElementKind::Native {
        if !element.attributes.is_empty() {
            return Err(syn::Error::new(
                element.tag.span(),
                "native accepts no attributes; place zgx-specific construction in its expression",
            ));
        }

        return match element.children.as_slice() {
            [Node::Expression(expression)] => Ok(quote!(#expression)),
            [] => Err(syn::Error::new(
                element.tag.span(),
                "native requires one expression evaluating to a zgx view",
            )),
            _ => Err(syn::Error::new(
                element.tag.span(),
                "native requires exactly one expression child",
            )),
        };
    }

    if matches!(element.kind(), ElementKind::Component) {
        return component(element, rake, key_override);
    }

    let mut view = match element.kind() {
        ElementKind::Container(role) => {
            let base = quote!(#rake::zgx::compose::div());

            match role {
                None => base,
                Some("Article") => quote!(#base.role(#rake::zgx::semantics::Role::Article)),
                Some(role) => {
                    return Err(syn::Error::new(
                        element.tag.span(),
                        format!(
                            "zgx has no semantic landmark role for `{role}`; use div and an explicit zgx role only when an equivalent exists"
                        ),
                    ));
                }
            }
        }
        ElementKind::Paragraph => {
            let text = text_element(element, rake)?;

            return attributes(element, text, rake, true, key_override);
        }
        ElementKind::Heading(level) => {
            let mut text = text_element(element, rake)?;
            let level = level as usize;

            text.extend(quote!(.heading(#level)));

            return attributes(element, text, rake, true, key_override);
        }
        ElementKind::List => {
            quote!(#rake::zgx::compose::div().role(#rake::zgx::semantics::Role::List))
        }
        ElementKind::ListItem => {
            quote!(#rake::zgx::compose::div().role(#rake::zgx::semantics::Role::ListItem))
        }
        ElementKind::Button => quote!(#rake::zgx::compose::button()),
        ElementKind::Entity
        | ElementKind::Native
        | ElementKind::Image
        | ElementKind::Svg
        | ElementKind::Rule => {
            return Err(syn::Error::new(
                element.tag.span(),
                format!(
                    "zgx lowering does not support <{}> yet",
                    element.display_name()
                ),
            ));
        }
        ElementKind::Link
        | ElementKind::Inline
        | ElementKind::Unsupported
        | ElementKind::Component => {
            return Err(syn::Error::new(
                element.tag.span(),
                format!("zgx lowering does not support <{}>", element.display_name()),
            ));
        }
    };

    view = attributes(element, view, rake, false, key_override)?;

    if !element.children.is_empty() {
        let children = element
            .children
            .iter()
            .map(|child| node(child, rake))
            .collect::<syn::Result<Vec<_>>>()?;

        view.extend(quote!(#(.child(#children))*));
    }

    Ok(view)
}

fn text_element(element: &Element, rake: &TokenStream) -> syn::Result<TokenStream> {
    let mut static_text = String::new();
    let mut dynamic = Vec::new();
    let mut all_static = true;

    for child in &element.children {
        match child {
            Node::Text(text) => {
                if all_static {
                    static_text.push_str(&text.value());
                }

                dynamic.push(quote!(#text));
            }
            Node::Expression(expression) => {
                all_static = false;
                dynamic.push(quote!((#expression)));
            }
            Node::Element(child) if child.display_name() == "br" => {
                if all_static {
                    static_text.push('\n');
                }

                dynamic.push(quote!("\n"));
            }
            _ => {
                return Err(syn::Error::new(
                    node_span(child),
                    "zgx paragraphs and headings support plain text, expressions and br in this phase; rich inline markup and control flow are unsupported",
                ));
            }
        }
    }

    let text = if all_static {
        let text = LitStr::new(&static_text, element.tag.span());

        quote!(#rake::zgx::compose::text(#text))
    } else {
        let placeholders = "{}".repeat(dynamic.len());

        quote!(#rake::zgx::compose::text_signal(move || format!(#placeholders, #(#dynamic),*)))
    };

    Ok(text)
}

fn attributes(
    element: &Element,
    mut view: TokenStream,
    rake: &TokenStream,
    textual: bool,
    key_override: Option<&syn::Ident>,
) -> syn::Result<TokenStream> {
    let mut skipped = TokenStream::new();

    for attribute in &element.attributes {
        // GPUI-only hooks degrade to one warning. Their values are not
        // expanded, because they name types this backend does not have.
        if attribute.name.starts_with("gpui:") {
            let name = &attribute.name;
            let start = attribute.span.start();
            let line = start.line as u32;
            let column = start.column as u32 + 1;

            skipped.extend(quote_spanned! {attribute.span=>
                #rake::portable::portable::warn_unsupported(
                    "zgx",
                    #name,
                    &#rake::portable::portable::SourceLocation::new(::std::file!(), #line, #column),
                );
            });

            continue;
        }

        if attribute.action().is_some() {
            return Err(syn::Error::new(
                attribute.span,
                "zgx lowering does not support typed GPUI actions; use on:event and match InputEvent::Action",
            ));
        }

        if attribute.name.starts_with("on:") || is_legacy_event(&attribute.name) {
            let method = event(attribute, rake)?;

            view.extend(quote_spanned!(attribute.span=> #method));
            continue;
        }

        let value = attribute.expression()?;

        let method = match attribute.name.as_str() {
            "id" => key_override.map_or_else(
                || quote!(.id(format!("{}", #value))),
                |key| quote!(.id(format!("{}", #key))),
            ),
            "class" => class(attribute, rake)?,
            "style" => quote!(.style({
                fn __rake_zgx_style<F>(style: F) -> #rake::zgx::style::Styles
                where
                    F: FnOnce(#rake::zgx::style::Styles) -> #rake::zgx::style::Styles,
                {
                    style(#rake::zgx::style::Styles::new())
                }
                __rake_zgx_style(#value)
            })),
            "disabled" if element.kind() == ElementKind::Button => {
                quote!(.disabled_when(move || (#value)))
            }
            "aria-label" => quote!(.accessible_label_when(move || format!("{}", #value))),
            "aria-description" => quote!(.accessible_description(format!("{}", #value))),
            "aria-expanded" => quote!(.expanded_when(move || (#value))),
            "role" => quote!(.role(#value)),
            "select-text" if textual => quote!(.selectable(#value)),
            "wrap" if textual => quote!(.text_wrap(#value)),
            "ellipsis" if textual => {
                quote!(.when(#value, |view| view.text_overflow(#rake::zgx::text_layout::TextOverflow::Ellipsis)))
            }
            "max-lines" if textual => quote!(.line_clamp((#value).max(1) as u32)),
            "focusable" => quote!(.focusable(#value)),
            name if name.starts_with("class:") => {
                return Err(syn::Error::new(
                    attribute.span,
                    "conditional class attributes are unsupported by the zgx lowering in this phase",
                ));
            }
            _ => {
                return Err(syn::Error::new(
                    attribute.span,
                    format!(
                        "unsupported zgx lowering attribute `{}` on <{}>",
                        attribute.name,
                        element.display_name()
                    ),
                ));
            }
        };

        view.extend(quote_spanned!(attribute.span=> #method));
    }

    if !skipped.is_empty() {
        view = quote!({
            #skipped
            #view
        });
    }

    Ok(view)
}

fn node_span(node: &Node) -> Span {
    match node {
        Node::Element(element) => element.tag.span(),
        Node::Text(text) => text.span(),
        Node::Expression(expression) => expression.span(),
        Node::If { condition, .. } => condition.span(),
        Node::Match { expression, .. } => expression.span(),
        Node::For { pattern, .. } => pattern.span(),
    }
}

fn node(node: &Node, rake: &TokenStream) -> syn::Result<TokenStream> {
    match node {
        Node::Element(element) => lower_element(element, rake),
        Node::Text(text) => Ok(quote_spanned!(text.span()=> #rake::zgx::compose::text(#text))),
        Node::Expression(expression) => Ok(
            quote_spanned!(expression.span()=> #rake::zgx::compose::text_signal(move || ::std::string::ToString::to_string(&(#expression)))),
        ),
        Node::If {
            condition,
            then_nodes,
            else_nodes,
        } => conditional(condition, then_nodes, else_nodes, rake),
        Node::Match { expression, arms } => match_node(expression, arms, rake),
        Node::For {
            pattern,
            iterator,
            children,
        } => keyed(pattern, iterator, children, rake),
    }
}

fn one<'a>(nodes: &'a [Node], construct: &str) -> syn::Result<&'a Node> {
    match nodes {
        [node] => Ok(node),
        [] => Err(syn::Error::new(
            Span::call_site(),
            format!("zgx {construct} branches require exactly one child"),
        )),
        nodes => Err(syn::Error::new(
            node_span(&nodes[1]),
            format!(
                "zgx {construct} branches require exactly one child; wrap siblings in an explicit container"
            ),
        )),
    }
}

fn conditional(
    condition: &Expr,
    then_nodes: &[Node],
    else_nodes: &[Node],
    rake: &TokenStream,
) -> syn::Result<TokenStream> {
    let then_node = node(one(then_nodes, "if")?, rake)?;

    if else_nodes.is_empty() {
        return Ok(quote!(#rake::zgx::compose::div().contents().child_when(
            move || if #condition { Some(true) } else { None },
            move |_, _cx| #then_node,
        )));
    }

    let else_node = node(one(else_nodes, "if")?, rake)?;

    Ok(quote!(#rake::zgx::compose::switch(
        move || (#condition),
        move |__rake_zgx_branch, _cx| if __rake_zgx_branch { #then_node } else { #else_node },
    ).contents()))
}

fn match_node(
    expression: &Expr,
    arms: &[MatchArm],
    rake: &TokenStream,
) -> syn::Result<TokenStream> {
    let mut bodies = TokenStream::new();

    for arm in arms {
        if arm.guard.is_some() {
            return Err(syn::Error::new_spanned(
                &arm.pattern,
                "zgx match lowering does not support guards because zgx switches on Clone + PartialEq selector values",
            ));
        }

        let pattern = &arm.pattern;
        let body = node(one(&arm.children, "match")?, rake)?;

        bodies.extend(quote!(#pattern => #body,));
    }

    Ok(quote!(#rake::zgx::compose::switch(
        move || (#expression),
        move |__rake_zgx_match, _cx| match __rake_zgx_match { #bodies },
    ).contents()))
}

fn keyed(
    pattern: &Pat,
    iterator: &Expr,
    children: &[Node],
    rake: &TokenStream,
) -> syn::Result<TokenStream> {
    let Pat::Ident(identifier) = pattern else {
        return Err(syn::Error::new_spanned(
            pattern,
            "zgx keyed for loops support one identifier pattern such as `for row in rows.get()`",
        ));
    };

    if identifier.by_ref.is_some() || identifier.subpat.is_some() {
        return Err(syn::Error::new_spanned(
            pattern,
            "zgx keyed for loops support one identifier pattern without references or subpatterns",
        ));
    }

    if children.len() != 1 {
        let span = children.first().map_or_else(|| pattern.span(), node_span);

        return Err(syn::Error::new(
            span,
            "zgx keyed for loops require exactly one element child per row",
        ));
    }

    let Node::Element(row) = &children[0] else {
        return Err(syn::Error::new(
            node_span(&children[0]),
            "zgx keyed for loops require one element row; text and expressions need an element wrapper",
        ));
    };

    let Some(id) = row.attribute("id") else {
        return Err(syn::Error::new(
            row.tag.span(),
            "zgx keyed for rows require an explicit stable id expression derived from row data",
        ));
    };

    let key = id.expression()?;
    let item = &identifier.ident;
    let key_identifier = format_ident!("__rake_zgx_key");
    let row = lower_element_with_key(row, rake, Some(&key_identifier))?;

    Ok(quote!({
        let __rake_zgx_items = ::std::rc::Rc::new(::std::cell::RefCell::new(::std::collections::HashMap::new()));
        #rake::zgx::compose::keyed({
            let __rake_zgx_items = ::std::rc::Rc::clone(&__rake_zgx_items);
            move || {
                let mut __rake_zgx_keys = ::std::vec::Vec::new();
                __rake_zgx_items.borrow_mut().clear();
                for #item in (#iterator) {
                    let #key_identifier = (#key);
                    __rake_zgx_items.borrow_mut().insert(#key_identifier.clone(), #item);
                    __rake_zgx_keys.push(#key_identifier);
                }
                __rake_zgx_keys
            }
        }, {
            let __rake_zgx_items = ::std::rc::Rc::clone(&__rake_zgx_items);
            move |#key_identifier, _cx| {
                let #item = __rake_zgx_items
                    .borrow_mut()
                    .remove(&#key_identifier)
                    .expect("rake zgx keyed row value missing for a new key");
                #row
            }
        }).contents()
    }))
}

fn component(
    element: &Element,
    rake: &TokenStream,
    key_override: Option<&syn::Ident>,
) -> syn::Result<TokenStream> {
    let path = element.tag_path();
    let mut fields = TokenStream::new();

    for attribute in &element.attributes {
        if !element.is_self_closing() && attribute.name == "children" {
            return Err(syn::Error::new(
                attribute.span,
                "component children must use either children={value} on a self-closing tag or nested markup, not both",
            ));
        }

        if attribute.name.starts_with("on:") || attribute.action().is_some() {
            return Err(syn::Error::new(
                attribute.span,
                "zgx components are typed structs; pass event callbacks as ordinary Rust properties",
            ));
        }

        let mut name = syn::parse_str::<syn::Ident>(&attribute.name).map_err(|_| {
            syn::Error::new(
                attribute.span,
                "component properties must be Rust field names",
            )
        })?;

        name.set_span(attribute.span);

        let value = if attribute.name == "id"
            && let Some(key) = key_override
        {
            quote!(#key)
        } else {
            match &attribute.value {
                AttributeValue::Expression(value) => quote!(#value),
                AttributeValue::Markup(markup) => {
                    let markup = lower_element(markup, rake)?;

                    quote!(#markup)
                }
            }
        };

        fields.extend(quote_spanned!(attribute.span=> #name: #value,));
    }

    if !element.is_self_closing() {
        let children = element
            .children
            .iter()
            .map(|child| node(child, rake))
            .collect::<syn::Result<Vec<_>>>()?;

        fields.extend(quote!(children: vec![#(#children),*],));
    }

    let defaults = element.defaults().map(|defaults| quote!(..#defaults));

    Ok(
        quote_spanned!(element.tag.span()=> #rake::ZgxComponent::into_view(#path { #fields #defaults })),
    )
}

fn is_legacy_event(name: &str) -> bool {
    matches!(
        name,
        "onclick" | "onkeydown" | "onkeyup" | "onmousemove" | "onmousedown" | "onmouseup"
    )
}

fn event(attribute: &Attribute, rake: &TokenStream) -> syn::Result<TokenStream> {
    let value = attribute.expression()?;
    let zero = matches!(value, Expr::Closure(closure) if closure.inputs.is_empty());

    let canonical = match attribute.name.as_str() {
        "onclick" => "click",
        "onkeydown" => "key-down",
        "onkeyup" => "key-up",
        "onmousemove" => "pointer-move",
        "onmousedown" => "pointer-down",
        "onmouseup" => "pointer-up",
        name => name.strip_prefix("on:").unwrap_or(name),
    };

    if canonical == "click" {
        return Ok(if zero {
            quote!(.on_click(#value))
        } else {
            quote!(.on_click_with(#value))
        });
    }

    let pattern = match canonical {
        "event" => None,
        "key-down" => Some(quote!(#rake::zgx::input::InputEvent::KeyDown { .. })),
        "key-up" => Some(quote!(#rake::zgx::input::InputEvent::KeyUp { .. })),
        "pointer-down" | "mouse-down" => {
            Some(quote!(#rake::zgx::input::InputEvent::PointerDown { .. }))
        }
        "pointer-up" | "mouse-up" => Some(quote!(#rake::zgx::input::InputEvent::PointerUp { .. })),
        "pointer-move" | "mouse-move" => {
            Some(quote!(#rake::zgx::input::InputEvent::PointerMove { .. }))
        }
        "pointer-enter" | "hover" => Some(quote!(#rake::zgx::input::InputEvent::PointerEnter)),
        "pointer-leave" => Some(quote!(#rake::zgx::input::InputEvent::PointerLeave)),
        "pointer-cancel" => Some(quote!(#rake::zgx::input::InputEvent::PointerCancel)),
        "focus" => Some(quote!(#rake::zgx::input::InputEvent::Focus)),
        "blur" => Some(quote!(#rake::zgx::input::InputEvent::Blur)),
        "input" | "text" => Some(
            quote!(#rake::zgx::input::InputEvent::Text(_) | #rake::zgx::input::InputEvent::ImeCommit(_)),
        ),
        _ => {
            return Err(syn::Error::new(
                attribute.span,
                format!(
                    "unsupported zgx event `{canonical}`; use on:event for the retained InputEvent stream or one of the documented specific events"
                ),
            ));
        }
    };

    if let Some(pattern) = pattern {
        let filtered = if zero {
            quote!({
                fn __rake_zgx_filtered<F>(mut handler: F) -> impl FnMut(&mut #rake::zgx::input::EventContext)
                where
                    F: FnMut() + 'static,
                {
                    move |cx: &mut #rake::zgx::input::EventContext| {
                        if matches!(&cx.event, #pattern) {
                            handler();
                        }
                    }
                }
                __rake_zgx_filtered(#value)
            })
        } else {
            quote!({
                fn __rake_zgx_filtered<F>(mut handler: F) -> impl FnMut(&mut #rake::zgx::input::EventContext)
                where
                    F: for<'event> FnMut(&'event mut #rake::zgx::input::EventContext) + 'static,
                {
                    move |cx: &mut #rake::zgx::input::EventContext| {
                        if matches!(&cx.event, #pattern) {
                            handler(cx);
                        }
                    }
                }
                __rake_zgx_filtered(#value)
            })
        };

        return Ok(quote_spanned!(attribute.span=> .on_event(#filtered)));
    }

    let forwarded = if zero {
        quote!({
            fn __rake_zgx_forwarded<F>(mut handler: F) -> impl FnMut(&mut #rake::zgx::input::EventContext)
            where
                F: FnMut() + 'static,
            {
                move |_cx: &mut #rake::zgx::input::EventContext| handler()
            }
            __rake_zgx_forwarded(#value)
        })
    } else {
        quote!({
            fn __rake_zgx_forwarded<F>(handler: F) -> impl FnMut(&mut #rake::zgx::input::EventContext)
            where
                F: for<'event> FnMut(&'event mut #rake::zgx::input::EventContext) + 'static,
            {
                handler
            }
            __rake_zgx_forwarded(#value)
        })
    };

    Ok(quote_spanned!(attribute.span=> .on_event(#forwarded)))
}

fn class(attribute: &Attribute, rake: &TokenStream) -> syn::Result<TokenStream> {
    let value = attribute.expression()?;

    View::validate_class_literal(value)?;

    let Expr::Lit(syn::ExprLit {
        lit: Lit::Str(classes),
        ..
    }) = value
    else {
        return Err(syn::Error::new_spanned(
            value,
            "zgx lowering supports only literal class strings in this phase",
        ));
    };

    let mut output = TokenStream::new();

    for class in classes.value().split_whitespace() {
        if class.contains(':') {
            return Err(syn::Error::new(
                classes.span(),
                format!(
                    "interaction and conditional variants such as `{class}` are unsupported by the zgx lowering"
                ),
            ));
        }

        output.extend(utility(class, classes.span(), rake)?);
    }

    Ok(output)
}

fn number(raw: &str) -> Option<f32> {
    (!raw.is_empty()
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        && raw.split('.').all(|part| !part.is_empty()))
    .then(|| raw.parse::<f32>().ok().filter(|n| n.is_finite()))?
}

fn length(raw: &str) -> Option<LengthValue> {
    if let Some(raw) = raw.strip_prefix('[').and_then(|raw| raw.strip_suffix(']')) {
        if let Some(px) = raw.strip_suffix("px").and_then(number) {
            return Some(LengthValue::Px(px));
        }

        if let Some(rem) = raw.strip_suffix("rem").and_then(number) {
            return Some(LengthValue::Px(rem * 16.));
        }

        if let Some(percent) = raw.strip_suffix('%').and_then(number) {
            return Some(LengthValue::Percent(percent / 100.));
        }

        return None;
    }

    if raw.contains('/') {
        let (numerator, denominator) = raw.split_once('/')?;

        return Some(LengthValue::Percent(
            numerator.parse::<f32>().ok()? / denominator.parse::<f32>().ok()?,
        ));
    }

    number(raw).map(|scale| LengthValue::Px(scale * 4.))
}

#[derive(Clone, Copy)]
enum LengthValue {
    Px(f32),
    Percent(f32),
}

fn length_method(method: &str, length: LengthValue, percent: bool) -> Option<TokenStream> {
    let (method, value) = match (length, percent) {
        (LengthValue::Px(value), _) => (method.to_owned(), value),
        (LengthValue::Percent(value), true) => (format!("{method}_percent"), value),
        (LengthValue::Percent(value), false) if method == "w" => ("w_percent".to_owned(), value),
        (LengthValue::Percent(value), false) if method == "h" => ("h_percent".to_owned(), value),
        (LengthValue::Percent(_), false) => return None,
    };

    // Fractions reach here as 0 to 1; zgx's `*_percent` setters take 0 to 100.
    let value = match length {
        LengthValue::Px(_) => value,
        LengthValue::Percent(_) => value * 100.,
    };

    let method = format_ident!("{method}");
    let value = proc_macro2::Literal::f32_suffixed(value);

    Some(quote!(.#method(#value)))
}

fn utility(class: &str, span: Span, rake: &TokenStream) -> syn::Result<TokenStream> {
    let unsupported = || {
        syn::Error::new(
            span,
            format!("class `{class}` is valid but unsupported by the zgx lowering"),
        )
    };

    let fixed = match class {
        "hidden" => Some(quote!(.hidden())),
        "visible" => Some(quote!(.visible())),
        "invisible" => Some(quote!(.invisible())),
        "flex-row" => Some(quote!(.flex_row())),
        "flex-col" => Some(quote!(.flex_col())),
        "flex-wrap" => Some(quote!(.flex_wrap())),
        "flex-nowrap" => Some(quote!(.flex_nowrap())),
        "items-start" => Some(quote!(.items_start())),
        "items-center" => Some(quote!(.items_center())),
        "items-baseline" => Some(quote!(.items_baseline())),
        "items-end" => Some(quote!(.items_end())),
        "items-stretch" => Some(quote!(.items_stretch())),
        "justify-start" => Some(quote!(.justify_start())),
        "justify-center" => Some(quote!(.justify_center())),
        "justify-end" => Some(quote!(.justify_end())),
        "justify-between" => Some(quote!(.justify_between())),
        "justify-around" => Some(quote!(.justify_around())),
        "grow" => Some(quote!(.flex_grow(1f32))),
        "grow-0" => Some(quote!(.flex_grow(0f32))),
        "shrink-0" => Some(quote!(.flex_shrink(0f32))),
        "w-full" => Some(quote!(.w_full())),
        "h-full" => Some(quote!(.h_full())),
        "min-w-0" => Some(quote!(.min_w(0f32))),
        "min-h-0" => Some(quote!(.min_h(0f32))),
        "overflow-hidden" => Some(quote!(.overflow_hidden())),
        "overflow-x-hidden" => Some(quote!(.overflow_x_hidden())),
        "overflow-y-hidden" => Some(quote!(.overflow_y_hidden())),
        "relative" => Some(quote!(.relative())),
        "absolute" => Some(quote!(.absolute())),
        "truncate" => Some(quote!(.truncate())),
        "whitespace-nowrap" => Some(quote!(.text_wrap(false))),
        "cursor-pointer" => Some(quote!(.cursor(#rake::zgx::cursor::Cursor::Pointer))),
        "select-text" => Some(quote!(.selectable(true))),
        "text-left" => Some(quote!(.text_align(#rake::zgx::text_layout::TextAlign::Left))),
        "text-center" => Some(quote!(.text_align(#rake::zgx::text_layout::TextAlign::Center))),
        "text-right" => Some(quote!(.text_align(#rake::zgx::text_layout::TextAlign::Right))),
        "font-normal" => Some(quote!(.font_weight(400u16))),
        "font-medium" => Some(quote!(.font_weight(500u16))),
        "font-semibold" => Some(quote!(.font_weight(600u16))),
        "font-bold" => Some(quote!(.font_weight(700u16))),
        "text-xs" => Some(quote!(.text_size(12f32))),
        "text-sm" => Some(quote!(.text_size(14f32))),
        "text-base" => Some(quote!(.text_size(16f32))),
        "text-lg" => Some(quote!(.text_size(18f32))),
        "text-xl" => Some(quote!(.text_size(20f32))),
        "text-2xl" => Some(quote!(.text_size(24f32))),
        "text-3xl" => Some(quote!(.text_size(30f32))),
        "rounded-none" => Some(quote!(.rounded(0f32))),
        "rounded-sm" => Some(quote!(.rounded(2f32))),
        "rounded" | "rounded-md" => Some(quote!(.rounded(6f32))),
        "rounded-lg" => Some(quote!(.rounded(8f32))),
        "rounded-xl" => Some(quote!(.rounded(12f32))),
        "border-0" => Some(quote!(.border(0f32))),
        "border" | "border-1" => Some(quote!(.border(1f32))),
        "border-2" => Some(quote!(.border(2f32))),
        _ => None,
    };

    if let Some(fixed) = fixed {
        return Ok(fixed);
    }

    if let Some(weight) = class.strip_prefix("opacity-") {
        let raw = weight
            .strip_prefix('[')
            .and_then(|raw| raw.strip_suffix(']'));

        let value = if let Some(raw) = raw {
            number(raw)
        } else {
            weight
                .parse::<u16>()
                .ok()
                .filter(|n| *n <= 100 && *n % 5 == 0)
                .map(|n| f32::from(n) / 100.)
        };

        if let Some(value) = value.filter(|value| (0.0..=1.0).contains(value)) {
            let value = proc_macro2::Literal::f32_suffixed(value);

            return Ok(quote!(.opacity(#value)));
        }

        return Err(unsupported());
    }

    for (prefix, method) in [
        ("text", "text_color"),
        ("bg", "bg"),
        ("border", "border_color"),
    ] {
        if let Some(hex) = class
            .strip_prefix(&format!("{prefix}-["))
            .and_then(|raw| raw.strip_suffix(']'))
            .filter(|raw| raw.starts_with('#'))
        {
            let digits = hex.strip_prefix('#').expect("filtered hex prefix");

            if digits.bytes().all(|byte| byte.is_ascii_hexdigit())
                && matches!(digits.len(), 3 | 6 | 8)
            {
                let expanded = if digits.len() == 3 {
                    digits.chars().flat_map(|c| [c, c]).collect::<String>()
                } else {
                    digits.to_owned()
                };

                let value = u32::from_str_radix(&expanded, 16).map_err(|_| unsupported())?;

                let constructor =
                    format_ident!("{}", if digits.len() == 8 { "rgba" } else { "rgb" });

                let method = format_ident!("{method}");

                return Ok(quote!(.#method(#rake::zgx::style::#constructor(#value))));
            }
        }
    }

    if let Some(font) = class
        .strip_prefix("font-[")
        .and_then(|raw| raw.strip_suffix(']'))
        && !font.is_empty()
    {
        let font = font.replace('_', " ");

        return Ok(quote!(.font_family(#font)));
    }

    let negative = class.starts_with('-');
    let unsigned = class.strip_prefix('-').unwrap_or(class);

    let percent_capable = matches!(
        unsigned.split_once('-').map(|(prefix, _)| prefix),
        Some(
            "p" | "px"
                | "py"
                | "pt"
                | "pr"
                | "pb"
                | "pl"
                | "m"
                | "mx"
                | "my"
                | "mt"
                | "mr"
                | "mb"
                | "ml"
        )
    );

    for prefix in [
        "min-w", "max-w", "min-h", "max-h", "gap-x", "gap-y", "size", "w", "h", "p", "px", "py",
        "pt", "pr", "pb", "pl", "m", "mx", "my", "mt", "mr", "mb", "ml", "gap", "top", "right",
        "bottom", "left", "basis", "text",
    ] {
        let Some(raw) = unsigned.strip_prefix(&format!("{prefix}-")) else {
            continue;
        };

        let Some(mut value) = length(raw) else {
            return Err(unsupported());
        };

        if negative {
            match value {
                LengthValue::Px(ref mut n) => *n = -*n,
                LengthValue::Percent(ref mut n) => *n = -*n,
            }
        }

        let method = match prefix {
            "min-w" => "min_w",
            "max-w" => "max_w",
            "min-h" => "min_h",
            "max-h" => "max_h",
            "gap-x" => "gap_x",
            "gap-y" => "gap_y",
            "size" => {
                let Some(length) = length_method("w", value, false) else {
                    return Err(unsupported());
                };

                let mut both = length;

                if let Some(height) = length_method("h", value, false) {
                    both.extend(height);
                }

                return Ok(both);
            }
            "basis" => "flex_basis",
            "text" => "text_size",
            _ => prefix,
        };

        let Some(tokens) = length_method(method, value, percent_capable) else {
            return Err(unsupported());
        };

        return Ok(tokens);
    }

    Err(unsupported())
}

#[cfg(test)]
mod tests {
    use quote::quote;

    use super::*;

    fn expansion(source: &str) -> String {
        let view: View = syn::parse_str(source).expect("valid view");

        view.expand_zgx(&quote!(::rake_zgx))
            .expect("lowering succeeds")
            .to_string()
    }

    #[test]
    fn container_button_and_class_expansion_snapshot() {
        assert_eq!(
            expansion(r#"<div class="flex-col gap-2"><button>"Save"</button></div>"#),
            r#"{ use :: rake_zgx :: zgx :: style :: Styled as _ ; :: rake_zgx :: zgx :: compose :: div () . flex_col () . gap (8f32) . child (:: rake_zgx :: zgx :: compose :: button () . child (:: rake_zgx :: zgx :: compose :: text ("Save"))) }"#
        );
    }

    #[test]
    fn control_flow_and_keyed_loops_expand_to_retained_regions() {
        let conditional = expansion(r#"<div>if ready { <p>"Ready"</p> }</div>"#);

        assert!(conditional.contains("child_when"));
        assert!(conditional.contains("contents"));

        let keyed =
            expansion(r#"<div>for row in rows.get() { <div id={row.id}>{row.name}</div> }</div>"#);

        assert!(keyed.contains("keyed"));
        assert!(keyed.contains("HashMap"));
        assert!(keyed.contains("clear ()"));
        assert!(keyed.contains("remove (& __rake_zgx_key)"));
    }

    #[test]
    fn unsupported_constructs_are_compile_errors() {
        let entity: View = syn::parse_str(r#"<view entity={&state}/>"#).expect("valid view");

        let error = entity
            .expand_zgx(&quote!(::rake_zgx))
            .expect_err("entity unsupported");

        assert!(error.to_string().contains("does not support <view>"));

        let image: View = syn::parse_str(r#"<img src={path} alt="Preview"/>"#).expect("valid view");

        let error = image
            .expand_zgx(&quote!(::rake_zgx))
            .expect_err("image unsupported");

        assert!(error.to_string().contains("does not support <img>"));
    }
}
