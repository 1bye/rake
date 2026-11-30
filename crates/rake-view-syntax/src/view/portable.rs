//! Backend-generic lowering for the experimental portable subset.
//!
//! This lowering is intentionally narrow: containers, static text, mixed
//! signal-bound text, buttons with `on:click`, and keyed `for` loops. It is
//! the Phase 1 spike from `docs/rfcs/renderer-agnostic-views.md`; anything
//! outside the subset is a compile error rather than a silent GPUI fallback.

use proc_macro2::TokenStream;
use quote::quote;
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
    /// Returns an error for any markup outside the Phase 1 subset.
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

fn expand_element(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    match element.kind() {
        ElementKind::Container(_) | ElementKind::List | ElementKind::ListItem => {
            expand_container(element, rake, param, cx, counter)
        }
        ElementKind::Paragraph | ElementKind::Heading(_) => {
            expand_text(element, rake, param, cx, counter)
        }
        ElementKind::Button => expand_button(element, rake, param, cx, counter),
        other => Err(syn::Error::new_spanned(
            &element.tag,
            format!("the portable subset does not support {other:?} elements yet"),
        )),
    }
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

fn spec_tokens(element: &Element, rake: &TokenStream) -> TokenStream {
    let id = attribute(element, "id").map_or_else(
        || quote!(id: ::core::option::Option::None,),
        |expression| quote!(id: ::core::option::Option::Some(::std::string::ToString::to_string(&(#expression))),),
    );

    let class = attribute(element, "class")
        .and_then(literal_string)
        .map_or_else(
            || quote!(class: ::core::option::Option::None,),
            |classes| {
                let literal = LitStr::new(&classes, proc_macro2::Span::call_site());

                quote!(class: ::core::option::Option::Some(::std::string::String::from(#literal)),)
            },
        );

    let direction = direction(element, rake);

    quote! {
        #rake::portable::ContainerSpec {
            #id
            #class
            direction: #direction,
        }
    }
}

fn expand_container(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    counter: &mut u32,
) -> syn::Result<TokenStream> {
    let spec = spec_tokens(element, rake);
    let mut children = Vec::new();

    for node in &element.children {
        children.push(expand_node(node, rake, param, cx, counter)?);
    }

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
        <#param as #rake::portable::Backend>::container(&mut *#cx, #spec, ::std::vec![#(#bindings),*])
    }})
}

fn expand_text(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    _counter: &mut u32,
) -> syn::Result<TokenStream> {
    let mut literal = String::new();
    let mut arguments: Vec<&Expr> = Vec::new();
    let mut dynamic = false;

    for node in &element.children {
        match node {
            Node::Text(text) => {
                literal.push_str(&text.value().replace('{', "{{").replace('}', "}}"))
            }
            Node::Expression(expression) => {
                literal.push_str("{}");
                arguments.push(expression);
                dynamic = true;
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &element.tag,
                    "portable text supports text and expressions only",
                ));
            }
        }
    }

    let format = LitStr::new(&literal, proc_macro2::Span::call_site());

    if dynamic {
        Ok(quote! {
            <#param as #rake::portable::Backend>::bound_text(&mut *#cx, move |#cx| {
            let _ = &#cx;
            ::std::format!(#format, #(#arguments),*)
        })
        })
    } else {
        Ok(quote! {
            <#param as #rake::portable::Backend>::text(&mut *#cx, #format)
        })
    }
}

fn expand_button(
    element: &Element,
    rake: &TokenStream,
    param: &Ident,
    cx: &Ident,
    _counter: &mut u32,
) -> syn::Result<TokenStream> {
    let mut label = String::new();

    for node in &element.children {
        match node {
            Node::Text(text) => label.push_str(&text.value()),
            _ => {
                return Err(syn::Error::new_spanned(
                    &element.tag,
                    "portable buttons support static label text only",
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

    let handler = handler.expression()?;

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

    let label = LitStr::new(&label, proc_macro2::Span::call_site());

    Ok(quote! {
        <#param as #rake::portable::Backend>::button(
            #cx,
            #rake::portable::ButtonSpec {
                #id
                #aria
                label: ::std::string::String::from(#label),
            },
            #handler,
        )
    })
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
        Node::For {
            pattern,
            iterator,
            children,
        } => expand_for(pattern, iterator, children, rake, param, cx, counter),
        _ => Err(syn::Error::new_spanned(
            cx.clone(),
            "the portable subset does not support this control-flow child yet",
        )),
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

    Ok(quote! {
        <#param as #rake::portable::Backend>::keyed(
            &mut *#cx,
            move |#cx| (#iterator),
            move |__rake_item| {
                let #pattern = ::core::clone::Clone::clone(__rake_item);
                #key
            },
            move |__rake_item, #cx| {
                let #pattern = __rake_item;
                #row
            },
        )
    })
}
