//! The `view!(gpui …)` lowering: the portable vocabulary built directly inside
//! a GPUI render.
//!
//! Unlike the generic lowering, nothing here is retained or deferred. Control
//! flow and expressions are ordinary Rust evaluated by the current render, so
//! they may borrow `self` and the view's `Context`, and `gpui:` attributes can
//! call GPUI builders directly. `for` rows run in a [`Setup::scope`] keyed by
//! their `id`, which keeps component state with the row.

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote};
use syn::spanned::Spanned;
use syn::{Expr, Ident, LitStr};

use super::portable::{Lower, button_spec_tokens, events_tokens, keyed_row, location, spec_tokens};

use super::{Attribute, AttributeValue, Element, Node, View, events};

const HOOKS: &str = "gpui:focus, gpui:key-context, gpui:style, gpui:role, gpui:aria-label, gpui:aria-description, gpui:aria-keyshortcuts, gpui:aria-expanded, gpui:scroll, gpui:tooltip, gpui:tab-navigation and gpui:on-<event>";

impl View {
    /// Lowers the portable vocabulary into the body of a GPUI render.
    ///
    /// The reactive context identifier names the `rake::portable::gpui::setup`
    /// value.
    ///
    /// # Errors
    /// Returns an error for markup outside the vocabulary.
    pub fn expand_gpui(&self, rake: &TokenStream) -> syn::Result<TokenStream> {
        self.validate_recovered()?;
        let root = self.root();
        let cx = self.context_ident();
        let param = quote!(#rake::portable_direct::GpuiDirectBackend);

        let mut lower = Lower::new(rake, &param, &cx, None);

        lower.inline = true;
        lower.collect_labels(root);

        let view = lower.element(root)?.into_single()?;
        let line = root.tag.span().start().line as u32;

        Ok(quote!({
            use #rake::gpui::prelude::FluentBuilder as _;
            use #rake::gpui::{
                InteractiveElement as _, IntoElement as _, ParentElement as _,
                StatefulInteractiveElement as _, Styled as _,
            };

            #rake::portable::gpui::expect_observed(&mut *#cx, ::std::file!(), #line);
            #view
        }))
    }
}

/// Whether `tokens` name `ident` anywhere.
fn mentions(tokens: TokenStream, ident: &Ident) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(candidate) => candidate == *ident,
        TokenTree::Group(group) => mentions(group.stream(), ident),
        _ => false,
    })
}

/// Whether a condition binds with `let`, so it cannot move into a block.
fn binds(condition: &Expr) -> bool {
    match condition {
        Expr::Let(_) => true,
        Expr::Binary(binary) => binds(&binary.left) || binds(&binary.right),
        _ => false,
    }
}

/// The `id` literal for an element the author did not name.
fn fallback_id(span: Span) -> TokenStream {
    let start = span.start();
    let line = start.line as u32;
    let column = start.column as u32 + 1;

    quote!(::std::concat!("rake::view:", ::std::file!(), ":", #line, ":", #column))
}

/// The accessible name a button derives from purely literal content.
fn literal_label(element: &Element) -> Option<String> {
    let labels: Option<Vec<_>> = element
        .children
        .iter()
        .map(|child| match child {
            Node::Text(text) => Some(text.value()),
            _ => None,
        })
        .collect();

    labels
        .filter(|labels| !labels.is_empty())
        .map(|labels| labels.join(" "))
}

/// Keeps the `disabled` state for the handlers, before the spec is consumed.
fn disabled_binding(element: &Element) -> Option<TokenStream> {
    element
        .attributes
        .iter()
        .any(|attribute| attribute.name.starts_with("on:"))
        .then(|| quote!(let __rake_disabled = __rake_spec.semantics.disabled.clone();))
}

fn observes_focus(element: &Element) -> bool {
    has_attribute(element, "on:focus") || has_attribute(element, "on:blur")
}

fn has_attribute(element: &Element, name: &str) -> bool {
    element
        .attributes
        .iter()
        .any(|attribute| attribute.name == name)
}

impl Lower<'_> {
    /// Evaluates `expression` with the reactive context identifier naming the
    /// neutral context, as it does in the generic lowering.
    pub(super) fn read(&self, expression: &impl ToTokens) -> TokenStream {
        let cx = self.cx;
        let tokens = expression.to_token_stream();

        if mentions(tokens.clone(), cx) {
            quote!({ let #cx = #cx.cx(); #tokens })
        } else {
            tokens
        }
    }

    /// `let __rake_node = …;` statements for the `gpui:` attributes of one
    /// element.
    fn hooks(&self, element: &Element) -> syn::Result<TokenStream> {
        let rake = self.rake;
        let node_ext = quote!(#rake::portable::gpui::NodeExt);
        let mut statements = TokenStream::new();

        for (index, hook_attribute) in element.attributes.iter().enumerate() {
            let name = hook_attribute.name.as_str();

            let Some(hook) = name.strip_prefix("gpui:") else {
                continue;
            };

            let value = hook_attribute.expression()?;

            if let Some(event) = hook.strip_prefix("on-") {
                // GPUI takes one hover listener per element and panics in
                // debug builds on a second.
                if event == "hover"
                    && (has_attribute(element, "on:pointer-enter")
                        || has_attribute(element, "on:pointer-leave"))
                {
                    return Err(syn::Error::new(
                        hook_attribute.span,
                        "gpui:on-hover cannot share an element with on:pointer-enter or on:pointer-leave",
                    ));
                }

                let listener = Attribute {
                    name: format!("on:{event}"),
                    span: hook_attribute.span,
                    action: None,
                    value: AttributeValue::Expression(Box::new(value.clone())),
                };

                let method = events::expand(&listener, rake, index)?;

                statements.extend(quote!(let __rake_node = __rake_node #method;));

                continue;
            }

            match hook {
                "focus" | "scroll" => super::require_borrowed_place(value, name)?,
                "key-context" | "style" | "role" | "aria-label" | "aria-description"
                | "aria-keyshortcuts" | "aria-expanded" | "tooltip" => {}
                "tab-navigation" => {
                    statements.extend(quote!(
                        let __rake_node = if #value {
                            __rake_node.on_key_down(#rake::__private::view_tab_navigation)
                        } else {
                            __rake_node
                        };
                    ));

                    continue;
                }
                _ => {
                    return Err(syn::Error::new(
                        hook_attribute.span,
                        format!("unknown `{name}` hook; supported hooks are {HOOKS}"),
                    ));
                }
            }

            let method = format_ident!(
                "gpui_{}",
                hook.replace('-', "_"),
                span = hook_attribute.span
            );

            statements.extend(quote!(let __rake_node = #node_ext::#method(__rake_node, #value);));
        }

        Ok(statements)
    }

    /// `let __rake_node = …;` for the portable `on:` handlers, when any.
    fn portable_events(&self, element: &Element) -> syn::Result<TokenStream> {
        let events = events_tokens(self, element)?;

        if !element
            .attributes
            .iter()
            .any(|attribute| attribute.name.starts_with("on:"))
        {
            return Ok(TokenStream::new());
        }

        let rake = self.rake;
        let cx = self.cx;

        Ok(if observes_focus(element) {
            quote! {
                let __rake_events = #events;
                let (__rake_node, __rake_focus) = #rake::portable::gpui::focus_events(
                    __rake_node,
                    &mut *#cx,
                    __rake_events,
                    __rake_disabled,
                    __rake_focus_key,
                );
            }
        } else {
            quote! {
                let __rake_events = #events;
                let __rake_node = #rake::portable::gpui::events(
                    __rake_node,
                    &mut *#cx,
                    __rake_events,
                    __rake_disabled,
                );
            }
        })
    }

    fn finish(&mut self, element: &Element, node: TokenStream) -> syn::Result<TokenStream> {
        let rake = self.rake;
        let events = self.portable_events(element)?;
        let hooks = self.hooks(element)?;
        let children = self.child_vec(&element.children)?;

        // A focus observer reports the element itself, from inside its view.
        let finished = if observes_focus(element) {
            quote!(#rake::portable::gpui::observe_focus(__rake_node, __rake_focus, __rake_described))
        } else {
            quote!(__rake_described.report(__rake_node))
        };

        Ok(quote! {{
            #node
            #events
            #hooks
            let __rake_children = #children;
            let mut __rake_node =
                #rake::gpui::ParentElement::children(__rake_node, __rake_children);
            let __rake_described = __rake_described.styled(&mut __rake_node);

            #finished
        }})
    }

    /// `let __rake_described = …;`, read from the spec before the node takes it.
    fn described_binding(&self, element: &Element, helper: &str) -> TokenStream {
        let rake = self.rake;
        let helper = Ident::new(helper, Span::call_site());
        let has_id = has_attribute(element, "id");

        let handlers = element
            .attributes
            .iter()
            .map(|attribute| attribute.name.as_str())
            .filter(|name| name.starts_with("on:") || name.starts_with("gpui:on-"));

        quote! {
            let __rake_described =
                #rake::portable::gpui::#helper(&__rake_spec, #has_id, &[#(#handlers),*]);
        }
    }

    /// `let __rake_spec = …;`, with an id of its own when GPUI keeps hover
    /// state under it.
    fn spec_binding(
        &self,
        element: &Element,
        spec: &TokenStream,
        fallback: &TokenStream,
    ) -> TokenStream {
        let hovers = has_attribute(element, "on:pointer-enter")
            || has_attribute(element, "on:pointer-leave");

        if !hovers {
            return quote!(let __rake_spec = #spec;);
        }

        let rake = self.rake;
        let cx = self.cx;

        quote! {
            let mut __rake_spec = #spec;

            #rake::portable::gpui::hover_id(&mut *#cx, &mut __rake_spec.id, #fallback);
        }
    }

    pub(super) fn inline_container(&mut self, element: &Element) -> syn::Result<TokenStream> {
        let rake = self.rake;
        let cx = self.cx;
        let spec = self.read(&spec_tokens(self, element)?);
        let fallback = fallback_id(element.tag.span());
        let spec = self.spec_binding(element, &spec, &fallback);
        let disabled = disabled_binding(element);
        let described = self.described_binding(element, "describe_container");

        self.finish(
            element,
            quote! {
                #spec
                #disabled
                #described
                let __rake_node =
                    #rake::portable::gpui::container(&mut *#cx, __rake_spec, #fallback);
            },
        )
    }

    pub(super) fn inline_button(&mut self, element: &Element) -> syn::Result<TokenStream> {
        let rake = self.rake;
        let cx = self.cx;

        if !has_attribute(element, "on:click") && !has_attribute(element, "gpui:on-click") {
            return Err(syn::Error::new_spanned(
                &element.tag,
                "buttons require on:click or gpui:on-click",
            ));
        }

        if observes_focus(element) && has_attribute(element, "gpui:focus") {
            return Err(syn::Error::new_spanned(
                &element.tag,
                "on:focus and on:blur track a focus handle of their own; with gpui:focus, subscribe to your handle instead",
            ));
        }

        let spec = self.read(&button_spec_tokens(self, element, "")?);
        let fallback = fallback_id(element.tag.span());
        let spec = self.spec_binding(element, &spec, &fallback);

        let focus_key = observes_focus(element).then(|| {
            quote! {
                let __rake_focus_key = #rake::portable::gpui::focus_key(
                    &mut *#cx,
                    __rake_spec.id.as_deref(),
                    #fallback,
                );
            }
        });

        let label = (!has_attribute(element, "aria-label")
            && !has_attribute(element, "aria-labelledby")
            && !has_attribute(element, "gpui:aria-label"))
        .then(|| literal_label(element))
        .flatten()
        .map(|label| {
            let label = LitStr::new(&label, Span::call_site());

            quote!(__rake_spec.aria_label = ::core::option::Option::Some(::std::string::String::from(#label));)
        });

        // `spec_binding` makes it mutable itself when GPUI needs a hover id.
        let spec = match &label {
            Some(_) => quote!(#spec
                let mut __rake_spec = __rake_spec;),
            None => spec,
        };

        let disabled = disabled_binding(element);
        let described = self.described_binding(element, "describe_button");

        self.finish(
            element,
            quote! {
                #spec
                #label
                #disabled
                #described
                #focus_key
                let __rake_node =
                    #rake::portable::gpui::button(&mut *#cx, __rake_spec, #fallback);
            },
        )
    }

    /// Builds the views of `nodes` in document order; control flow flattens
    /// into the surrounding children.
    pub(super) fn child_vec(&mut self, nodes: &[Node]) -> syn::Result<TokenStream> {
        let views = Ident::new("__rake_views", Span::mixed_site());
        let pushes = self.pushes(nodes, &views)?;

        let rake = self.rake;

        Ok(quote! {{
            let mut #views = ::std::vec::Vec::<#rake::gpui::AnyElement>::new();
            #pushes
            #views
        }})
    }

    fn pushes(&mut self, nodes: &[Node], views: &Ident) -> syn::Result<TokenStream> {
        nodes.iter().map(|node| self.push(node, views)).collect()
    }

    fn push(&mut self, node: &Node, views: &Ident) -> syn::Result<TokenStream> {
        let rake = self.rake;
        let param = self.param;
        let cx = self.cx;

        Ok(match node {
            Node::Element(element) => {
                let view = self.element(element)?.into_single()?;

                quote!(#views.push(#view);)
            }
            Node::Text(text) => {
                let location = location(text.span(), rake);

                quote! {
                    #views.push(<#param as #rake::portable::Backend>::located_text(
                        &mut *#cx,
                        #location,
                        #text,
                    ));
                }
            }
            Node::Expression(expression) => {
                let value = self.read(expression);
                let location = location(expression.span(), rake);

                quote!(#views.push(#rake::portable::gpui::child(#value, #location, &mut *#cx));)
            }
            Node::If {
                condition,
                then_nodes,
                else_nodes,
            } => {
                let condition = if binds(condition) {
                    condition.to_token_stream()
                } else {
                    self.read(condition)
                };

                let then_views = self.pushes(then_nodes, views)?;

                if else_nodes.is_empty() {
                    quote!(if #condition { #then_views })
                } else {
                    let else_views = self.pushes(else_nodes, views)?;

                    quote!(if #condition { #then_views } else { #else_views })
                }
            }
            Node::Match { expression, arms } => {
                let expression = self.read(expression);
                let mut bodies = TokenStream::new();

                for arm in arms {
                    let pattern = &arm.pattern;
                    let guard = arm.guard.as_ref().map(|guard| quote!(if #guard));
                    let body = self.pushes(&arm.children, views)?;

                    bodies.extend(quote!(#pattern #guard => { #body },));
                }

                quote!(match #expression { #bodies })
            }
            Node::For {
                pattern,
                iterator,
                children,
            } => {
                let (row, key) = keyed_row("", iterator, children)?;
                let view = self.row(row)?;

                let key = self.read(key);
                let iterator_tokens = self.read(iterator);
                let start = iterator.span().start();
                let line = start.line as u32;
                let column = start.column as u32 + 1;
                let keys = Ident::new("__rake_keys", Span::mixed_site());
                let row_key = Ident::new("__rake_key", Span::mixed_site());

                quote! {{
                    let mut #keys = ::std::collections::HashSet::new();

                    for #pattern in #iterator_tokens {
                        let #row_key = ::std::string::ToString::to_string(&(#key));

                        ::std::assert!(
                            #keys.insert(::std::clone::Clone::clone(&#row_key)),
                            "duplicate view key",
                        );

                        #cx.scope(
                            ("rake::view::row", ::std::file!(), #line, #column, #row_key),
                            |#cx| {
                                let _ = &#cx;
                                #views.push(#view);
                            },
                        );
                    }
                }}
            }
        })
    }

    /// The source location of one element, for diagnostics.
    pub(super) fn locate(&self, span: Span) -> TokenStream {
        location(span, self.rake)
    }
}
