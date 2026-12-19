//! Backend-generic lowering for portable markup.
//!
//! This lowering covers the portable primitive vocabulary: semantic containers,
//! text elements, buttons, keyed lists, and conditional regions. It deliberately
//! emits constructor calls over the backend type selected by the invocation.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::spanned::Spanned;
use syn::{Expr, Ident, LitStr};

use super::{AttributeValue, Element, ElementKind, Node, View};

impl View {
    /// Lowers the parsed markup into `<B as Backend>::…` constructor calls.
    ///
    /// The emitted code is generic over the backend type parameter in scope
    /// and uses the reactive context identifier from the `cx =>` prefix for
    /// both construction and reactive closures.
    ///
    /// # Errors
    /// Returns an error for markup outside the portable subset.
    pub fn expand_portable(&self, rake: &TokenStream, param: &Ident) -> syn::Result<TokenStream> {
        self.validate_recovered()?;
        let root = self.root();

        let cx = root
            .reactive_context()
            .cloned()
            .unwrap_or_else(|| Ident::new("cx", proc_macro2::Span::call_site()));

        let mut counter = 0_u32;

        expand_element(root, rake, param, &cx, &mut counter)
    }
}

fn attribute<'a>(element: &'a Element, name: &str) -> Option<&'a Expr> {
    element
        .attributes
        .iter()
        .find(|attribute| attribute.name == name)
        .and_then(|attribute| match &attribute.value {
            AttributeValue::Expression(expression) => Some(&**expression),
            AttributeValue::Markup(_) => None,
        })
}

fn attribute_span(element: &Element, name: &str) -> Option<Span> {
    element
        .attributes
        .iter()
        .find(|attribute| attribute.name == name)
        .map(|attribute| attribute.span)
}

fn literal_string(expression: &Expr) -> Option<String> {
    if let Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(value),
        ..
    }) = expression
    {
        Some(value.value())
    } else {
        None
    }
}

fn location(span: Span, rake: &TokenStream) -> TokenStream {
    let start = span.start();
    let line = start.line as u32;
    let column = start.column as u32 + 1;

    quote!(#rake::portable::SourceLocation::new(::std::file!(), #line, #column))
}

fn class_literals(element: &Element) -> syn::Result<Option<(String, Span)>> {
    let Some(expression) = attribute(element, "class") else {
        return Ok(None);
    };

    View::validate_class_literal(expression)?;

    let Some(classes) = literal_string(expression) else {
        return Err(syn::Error::new_spanned(
            expression,
            "portable class requires a literal utility string",
        ));
    };

    Ok(Some((
        classes,
        attribute_span(element, "class").unwrap_or_else(Span::call_site),
    )))
}

fn style_tokens(element: &Element, rake: &TokenStream) -> syn::Result<TokenStream> {
    let Some((classes, span)) = class_literals(element)? else {
        return Ok(quote!(#rake::portable::Style::default()));
    };

    let location = location(span, rake);

    let utilities = classes.split_whitespace().map(|class| {
        let class = LitStr::new(class, Span::call_site());

        quote!(#rake::portable::UtilityUse::new(#class, #location.clone()))
    });

    Ok(quote! {
        #rake::portable::Style::from_utilities(&[#(#utilities),*])
    })
}

fn kind_tokens(element: &Element, rake: &TokenStream) -> syn::Result<TokenStream> {
    let kind = match element.kind() {
        ElementKind::Container(_) | ElementKind::Inline => match element.display_name() {
            "section" => quote!(#rake::portable::ElementKind::Section),
            "article" => quote!(#rake::portable::ElementKind::Article),
            "span" => quote!(#rake::portable::ElementKind::Span),
            "strong" => quote!(#rake::portable::ElementKind::Strong),
            "em" => quote!(#rake::portable::ElementKind::Emphasis),
            "br" => quote!(#rake::portable::ElementKind::LineBreak),
            _ => quote!(#rake::portable::ElementKind::Div),
        },
        ElementKind::Paragraph => quote!(#rake::portable::ElementKind::Paragraph),
        ElementKind::Heading(level) => {
            quote!(#rake::portable::ElementKind::Heading(#level))
        }
        ElementKind::List => quote!(#rake::portable::ElementKind::List),
        ElementKind::ListItem => quote!(#rake::portable::ElementKind::ListItem),
        ElementKind::Button => quote!(#rake::portable::ElementKind::Button),
        other => {
            return Err(syn::Error::new_spanned(
                &element.tag,
                format!(
                    "{other:?} elements are outside the portable vocabulary; use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                ),
            ));
        }
    };

    Ok(quote!(::core::option::Option::Some(#kind)))
}

fn direction(element: &Element, rake: &TokenStream) -> TokenStream {
    let classes = attribute(element, "class")
        .and_then(literal_string)
        .unwrap_or_default();

    if classes.split_whitespace().any(|class| class == "flex-row") {
        quote!(::core::option::Option::Some(#rake::portable::Direction::Row))
    } else if classes
        .split_whitespace()
        .any(|class| class == "flex-col" || class == "flex")
    {
        quote!(::core::option::Option::Some(#rake::portable::Direction::Column))
    } else {
        quote!(::core::option::Option::None)
    }
}

fn spec_tokens(element: &Element, rake: &TokenStream) -> syn::Result<TokenStream> {
    let id = attribute(element, "id").map_or_else(
        || quote!(id: ::core::option::Option::None,),
        |expression| quote!(id: ::core::option::Option::Some(::std::string::ToString::to_string(&(#expression))),),
    );

    let class = class_literals(element)?.map_or_else(
        || quote!(class: ::core::option::Option::None,),
        |(classes, _)| {
            let literal = LitStr::new(&classes, proc_macro2::Span::call_site());

            quote!(class: ::core::option::Option::Some(::std::string::String::from(#literal)),)
        },
    );

    let style = style_tokens(element, rake)?;
    let direction = direction(element, rake);
    let kind = kind_tokens(element, rake)?;

    let aria = attribute(element, "aria-label").and_then(literal_string).map_or_else(
        || quote!(aria_label: ::core::option::Option::None,),
        |label| {
            let literal = LitStr::new(&label, proc_macro2::Span::call_site());

            quote!(aria_label: ::core::option::Option::Some(::std::string::String::from(#literal)),)
        },
    );

    let location = location(element.tag.span(), rake);

    Ok(quote! {
        #rake::portable::ContainerSpec {
            kind: #kind,
            #id
            #class
            style: #style,
            direction: #direction,
            #aria
            location: #location,
        }
    })
}

fn closure_arity(expression: &Expr) -> Option<usize> {
    if let Expr::Closure(closure) = expression {
        Some(closure.inputs.len())
    } else {
        None
    }
}

fn adapt_click_handler(expression: &Expr, cx: &Ident) -> syn::Result<TokenStream> {
    match closure_arity(expression) {
        Some(0) => Ok(quote!(move |_event, #cx| (#expression)())),
        Some(1) => Ok(quote!(move |_event, #cx| (#expression)(#cx))),
        Some(2) | None => Ok(quote!(#expression)),
        Some(_) => Err(syn::Error::new_spanned(
            expression,
            "three-argument GPUI handlers are not portable; use a portable `(event, cx)` handler or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
        )),
    }
}

fn adapt_key_handler(expression: &Expr, cx: &Ident) -> syn::Result<TokenStream> {
    adapt_click_handler(expression, cx)
}

fn events_tokens(element: &Element, cx: &Ident, rake: &TokenStream) -> syn::Result<TokenStream> {
    for attribute in &element.attributes {
        if attribute.action().is_some() {
            return Err(syn::Error::new(
                attribute.span,
                "typed GPUI actions are not portable; use portable events or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
            ));
        }

        let portable = matches!(
            attribute.name.as_str(),
            "id" | "class" | "aria-label" | "on:click" | "on:key-down" | "on:key-up"
        );

        if !portable {
            let escape = match attribute.name.as_str() {
                "style" => {
                    "GPUI style closures are not portable; use typed portable class utilities or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                }
                "focus" | "scroll" | "key-context" | "tab-navigation" => {
                    "retained GPUI focus, scroll, and keymap handles are not portable; use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                }
                name if name.starts_with("on:") => {
                    "this GPUI event shape is not portable; use a zero-, one-, or two-argument portable handler or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                }
                _ => {
                    "this attribute is outside the portable vocabulary; use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                }
            };

            return Err(syn::Error::new(attribute.span, escape));
        }
    }

    let mut click = None;
    let mut key_down = None;
    let mut key_up = None;

    for attribute in &element.attributes {
        let expression = match &attribute.value {
            AttributeValue::Expression(expression) => &**expression,
            AttributeValue::Markup(_) => continue,
        };

        match attribute.name.as_str() {
            "on:click" => click = Some(adapt_click_handler(expression, cx)?),
            "on:key-down" => key_down = Some(adapt_key_handler(expression, cx)?),
            "on:key-up" => key_up = Some(adapt_key_handler(expression, cx)?),
            _ => {}
        }
    }

    let click = click.map_or_else(
        || quote!(on_click: ::core::option::Option::None,),
        |handler| quote!(on_click: ::core::option::Option::Some(::std::boxed::Box::new(#handler)),),
    );

    let key_down = key_down.map_or_else(
        || quote!(on_key_down: ::core::option::Option::None,),
        |handler| quote!(on_key_down: ::core::option::Option::Some(::std::boxed::Box::new(#handler)),),
    );

    let key_up = key_up.map_or_else(
        || quote!(on_key_up: ::core::option::Option::None,),
        |handler| quote!(on_key_up: ::core::option::Option::Some(::std::boxed::Box::new(#handler)),),
    );

    Ok(quote! {
        #rake::portable::EventHandlers {
            #click
            #key_down
            #key_up
        }
    })
}

fn expand_element(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    match element.kind() {
        ElementKind::Container(_)
        | ElementKind::List
        | ElementKind::ListItem
        | ElementKind::Paragraph
        | ElementKind::Heading(_)
        | ElementKind::Inline => expand_container(element, rake, param, cx, counter),
        ElementKind::Button => expand_button(element, rake, param, cx, counter),
        ElementKind::Native => expand_native(element, rake, param),
        other => Err(syn::Error::new_spanned(
            &element.tag,
            format!(
                "{other:?} elements are outside the portable vocabulary; use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
            ),
        )),
    }
}

fn expand_container(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    let spec = spec_tokens(element, rake)?;
    let events = events_tokens(element, cx, rake)?;
    let children = expand_children(&element.children, rake, param, cx, counter)?;

    let bindings: Vec<_> = children
        .iter()
        .map(|_| {
            let index = *counter;

            *counter += 1;

            Ident::new(
                &format!("__rake_child_{index}"),
                proc_macro2::Span::mixed_site(),
            )
        })
        .collect();

    Ok(quote! {{
        #(let #bindings = #children;)*
        <#param as #rake::portable::Backend>::container(
            &mut *#cx,
            #spec,
            ::std::vec![#(#bindings),*],
            #events,
            ::core::default::Default::default(),
        )
    }})
}

fn expand_native(element: &Element, rake: &TokenStream, param: &Ident) -> syn::Result<TokenStream> {
    if !element.attributes.is_empty() {
        return Err(syn::Error::new(
            element.tag.span(),
            "native accepts no attributes; place backend-specific construction in its expression",
        ));
    }

    match element.children.as_slice() {
        [Node::Expression(expression)] => Ok(quote! {
            <#param as #rake::portable::Backend>::embed_native(move || #expression)
        }),
        [] => Err(syn::Error::new(
            element.tag.span(),
            "native requires one expression evaluating to the backend-native view",
        )),
        _ => Err(syn::Error::new(
            element.tag.span(),
            "native requires exactly one expression child",
        )),
    }
}

fn expand_button(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    let mut label = String::new();
    let mut children = Vec::new();

    for node in &element.children {
        match node {
            Node::Text(text) => label.push_str(&text.value()),
            Node::Element(_) | Node::Expression(_) => {
                children.push(expand_node(node, rake, param, cx, counter)?);
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &element.tag,
                    "portable buttons support text and element children only",
                ));
            }
        }
    }

    let handler = element
        .attributes
        .iter()
        .find(|attribute| attribute.name == "on:click")
        .ok_or_else(|| {
            syn::Error::new_spanned(&element.tag, "portable buttons require on:click")
        })?;

    let handler = adapt_click_handler(handler.expression()?, cx)?;

    let id = attribute(element, "id").map_or_else(
        || quote!(id: ::core::option::Option::None,),
        |expression| quote!(id: ::core::option::Option::Some(::std::string::ToString::to_string(&(#expression))),),
    );

    let aria = attribute(element, "aria-label").and_then(literal_string).map_or_else(
        || quote!(aria_label: ::core::option::Option::None,),
        |label| {
            let literal = LitStr::new(&label, proc_macro2::Span::call_site());

            quote!(aria_label: ::core::option::Option::Some(::std::string::String::from(#literal)),)
        },
    );

    let class = class_literals(element)?.map_or_else(
        || quote!(class: ::core::option::Option::None,),
        |(classes, _)| {
            let literal = LitStr::new(&classes, proc_macro2::Span::call_site());

            quote!(class: ::core::option::Option::Some(::std::string::String::from(#literal)),)
        },
    );

    let style = style_tokens(element, rake)?;
    let location = location(element.tag.span(), rake);
    let label = LitStr::new(&label, proc_macro2::Span::call_site());

    let constructed = quote! {
        <#param as #rake::portable::Backend>::button(
            #cx,
            #rake::portable::ButtonSpec {
                #id
                #aria
                label: ::std::string::String::from(#label),
                #class
                style: #style,
                location: #location,
            },
            #handler,
            ::core::default::Default::default(),
        )
    };

    if children.is_empty() {
        Ok(constructed)
    } else {
        Err(syn::Error::new_spanned(
            &element.tag,
            "portable button children beyond static text are Phase 3 scope",
        ))
    }
}

fn expand_children(
    nodes: &[Node],
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<Vec<TokenStream>> {
    nodes
        .iter()
        .map(|node| expand_node(node, rake, param, cx, counter))
        .collect()
}

fn expand_group(
    nodes: &[Node],
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    if nodes.len() == 1 {
        return expand_node(&nodes[0], rake, param, cx, counter);
    }

    let children = expand_children(nodes, rake, param, cx, counter)?;

    let bindings: Vec<_> = children
        .iter()
        .map(|_| {
            let index = *counter;

            *counter += 1;

            Ident::new(
                &format!("__rake_child_{index}"),
                proc_macro2::Span::mixed_site(),
            )
        })
        .collect();

    let location = location(Span::call_site(), rake);

    Ok(quote! {{
        #(let #bindings = #children;)*
        <#param as #rake::portable::Backend>::container(
            &mut *#cx,
            #rake::portable::ContainerSpec {
                kind: ::core::option::Option::Some(#rake::portable::ElementKind::Span),
                location: #location,
                ..::core::default::Default::default()
            },
            ::std::vec![#(#bindings),*],
            ::core::default::Default::default(),
            ::core::default::Default::default(),
        )
    }})
}

fn expand_node(
    node: &Node,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    match node {
        Node::Element(element) => expand_element(element, rake, param, cx, counter),
        Node::Text(text) => Ok(quote! {
            <#param as #rake::portable::Backend>::text(&mut *#cx, #text)
        }),
        Node::Expression(expression) => {
            let location = location(expression.span(), rake);

            Ok(quote! {
                <#param as #rake::portable::Backend>::bound_text(&mut *#cx, #location, move |#cx| {
                    let _ = &#cx;
                    ::std::string::ToString::to_string(&(#expression))
                })
            })
        }
        Node::If {
            condition,
            then_nodes,
            else_nodes,
        } => {
            let then_view = expand_group(then_nodes, rake, param, cx, counter)?;
            let else_view = expand_group(else_nodes, rake, param, cx, counter)?;

            let location = location(condition.span(), rake);

            Ok(quote! {
                <#param as #rake::portable::Backend>::conditional(
                    &mut *#cx,
                    #location,
                    move |#cx| {
                        let _ = &#cx;
                        #condition
                    },
                    move |__rake_branch, #cx| {
                        let _ = &#cx;
                        if __rake_branch {
                            #then_view
                        } else {
                            #else_view
                        }
                    },
                )
            })
        }
        Node::For {
            pattern,
            iterator,
            children,
        } => expand_for(pattern, iterator, children, rake, param, cx, counter),
        Node::Match { expression, arms } => {
            if arms.is_empty() {
                return Err(syn::Error::new_spanned(
                    expression,
                    "portable match regions require at least one arm",
                ));
            }

            let mut bodies = TokenStream::new();

            for arm in arms {
                let pattern = &arm.pattern;

                let guard = arm
                    .guard
                    .as_ref()
                    .map(|guard| quote!(if #guard))
                    .unwrap_or_default();

                let body = expand_group(&arm.children, rake, param, cx, counter)?;

                bodies.extend(quote!(#pattern #guard => #body,));
            }

            let location = location(expression.span(), rake);

            Ok(quote! {
                <#param as #rake::portable::Backend>::conditional(
                    &mut *#cx,
                    #location,
                    move |#cx| {
                        let _ = &#cx;
                        #expression
                    },
                    move |__rake_match, #cx| {
                        let _ = &#cx;
                        match __rake_match {
                            #bodies
                        }
                    },
                )
            })
        }
    }
}

fn expand_for(
    pattern: &syn::Pat,
    iterator: &Expr,
    children: &[Node],
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    if children.len() != 1 {
        return Err(syn::Error::new_spanned(
            iterator,
            "portable keyed loops require exactly one child element",
        ));
    }

    let Node::Element(row) = &children[0] else {
        return Err(syn::Error::new_spanned(
            iterator,
            "portable keyed loops require an element child",
        ));
    };

    let key = attribute(row, "id").ok_or_else(|| {
        syn::Error::new_spanned(
            &row.tag,
            "portable keyed rows require a stable id expression",
        )
    })?;

    let row = expand_element(row, rake, param, cx, counter)?;

    let location = location(iterator.span(), rake);

    Ok(quote! {
        <#param as #rake::portable::Backend>::keyed(
            &mut *#cx,
            #location,
            move |#cx| {
                let _ = &#cx;
                #iterator
            },
            move |__rake_item| {
                let #pattern = ::core::clone::Clone::clone(__rake_item);
                #key
            },
            move |__rake_item, #cx| {
                let _ = &#cx;
                let #pattern = __rake_item;
                #row
            },
        )
    })
}
