//! Backend-generic lowering for portable markup.
//!
//! This lowering covers the portable primitive vocabulary: semantic containers,
//! text elements, buttons, text inputs, keyed lists, conditional regions, and
//! component tags. It deliberately emits constructor calls over the backend type
//! selected by the invocation.
//!
//! Roles, names and states become the spec's `Semantics`. `aria-labelledby`
//! is resolved here, against the literal text of the element with that `id` in
//! the same `view!`, so no backend needs an id registry.

use std::collections::HashMap;

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Expr, Ident, LitStr};

use super::{Attribute, AttributeValue, Element, ElementKind, Node, View};

/// One lowered node: either a single backend view or a spread of views.
///
/// A spread arises only from the `{children}` splice inside a portable
/// component: the expression evaluates to [`portable::Children`], which
/// expands to several child views rather than one.
pub(super) struct Expanded {
    tokens: TokenStream,
    spread: bool,
}

impl Expanded {
    fn single(tokens: TokenStream) -> Self {
        Self {
            tokens,
            spread: false,
        }
    }

    fn spread(tokens: TokenStream) -> Self {
        Self {
            tokens,
            spread: true,
        }
    }

    /// Returns the tokens when the expansion produces exactly one view.
    pub(super) fn into_single(self) -> syn::Result<TokenStream> {
        if self.spread {
            return Err(syn::Error::new(
                Span::call_site(),
                "the children collection can only be spliced as a direct child of a container element",
            ));
        }

        Ok(self.tokens)
    }
}

/// Mutable lowering state shared by every expansion helper.
pub(super) struct Lower<'a> {
    pub(super) rake: &'a TokenStream,
    pub(super) param: &'a TokenStream,
    pub(super) cx: &'a Ident,
    counter: u32,
    children: Option<&'a Ident>,
    /// Set by `view!(gpui …)`: build inline in a GPUI render (see `gpui.rs`).
    pub(super) inline: bool,
    /// The layout of the element whose children are being lowered, when a
    /// keyed list there has to be told about it.
    list_layout: Option<TokenStream>,
    /// The literal text of every element with a literal `id`, for
    /// `aria-labelledby`. `None` when elements sharing the id differ.
    labels: HashMap<String, Option<String>>,
}

impl<'a> Lower<'a> {
    pub(super) fn new(
        rake: &'a TokenStream,
        param: &'a TokenStream,
        cx: &'a Ident,
        children: Option<&'a Ident>,
    ) -> Self {
        Self {
            rake,
            param,
            cx,
            counter: 0,
            children,
            inline: false,
            list_layout: None,
            labels: HashMap::new(),
        }
    }

    /// Records the elements under `element` that `aria-labelledby` can name.
    pub(super) fn collect_labels(&mut self, element: &Element) {
        if let Some(id) = attribute(element, "id").and_then(literal_string)
            && let Some(text) = literal_text(element)
        {
            self.labels
                .entry(id)
                .and_modify(|label| {
                    if label.as_deref() != Some(&*text) {
                        *label = None;
                    }
                })
                .or_insert(Some(text));
        }

        for attribute in &element.attributes {
            if let AttributeValue::Markup(markup) = &attribute.value {
                self.collect_labels(markup);
            }
        }

        self.collect_node_labels(&element.children);
    }

    fn collect_node_labels(&mut self, nodes: &[Node]) {
        for node in nodes {
            match node {
                Node::Element(element) => self.collect_labels(element),
                Node::Text(_) | Node::Expression(_) => {}
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    self.collect_node_labels(then_nodes);
                    self.collect_node_labels(else_nodes);
                }
                Node::For { children, .. } => self.collect_node_labels(children),
                Node::Match { arms, .. } => {
                    for arm in arms {
                        self.collect_node_labels(&arm.children);
                    }
                }
            }
        }
    }

    fn next_binding(&mut self) -> Ident {
        let index = self.counter;

        self.counter += 1;

        Ident::new(
            &format!("__rake_child_{index}"),
            proc_macro2::Span::mixed_site(),
        )
    }
}

impl View {
    /// Lowers the parsed markup into `<B as Backend>::…` constructor calls.
    ///
    /// The emitted code is generic over the backend type in scope and uses
    /// the reactive context identifier from the `cx =>` prefix for both
    /// construction and reactive closures.
    ///
    /// # Errors
    /// Returns an error for markup outside the portable subset.
    pub fn expand_portable(
        &self,
        rake: &TokenStream,
        param: &TokenStream,
    ) -> syn::Result<TokenStream> {
        self.expand_portable_with(rake, param, None)
    }

    /// Lowers the parsed markup like [`View::expand_portable`], additionally
    /// treating an expression child that is exactly `children` as a splice of
    /// a [`portable::Children`] collection. Portable components use this so
    /// `{children}` inside their `view!` tail inserts the received children.
    ///
    /// # Errors
    /// Returns an error for markup outside the portable subset.
    pub fn expand_portable_with(
        &self,
        rake: &TokenStream,
        param: &TokenStream,
        children: Option<&Ident>,
    ) -> syn::Result<TokenStream> {
        self.validate_recovered()?;
        let root = self.root();
        let cx = self.context_ident();
        let mut lower = Lower::new(rake, param, &cx, children);

        lower.collect_labels(root);

        lower.element(root).and_then(Expanded::into_single)
    }
}

pub(super) fn attribute<'a>(element: &'a Element, name: &str) -> Option<&'a Expr> {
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

pub(super) fn location(span: Span, rake: &TokenStream) -> TokenStream {
    let start = span.start();
    let line = start.line as u32;
    let column = start.column as u32 + 1;

    quote!(#rake::portable::SourceLocation::new(::std::file!(), #line, #column))
}

fn class_literals(element: &Element) -> syn::Result<Option<(String, Span)>> {
    let Some(expression) = attribute(element, "class") else {
        return Ok(None);
    };

    // Checked before the shared grammar, which suggests a style closure.
    let Some(classes) = literal_string(expression) else {
        return Err(syn::Error::new_spanned(
            expression,
            "portable class requires a literal utility string; choose between literal classes with `if` or `match` around the elements, or use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
        ));
    };

    // `focus-ring` and `disabled:` exist only here, so the shared grammar
    // checks what is left of those classes.
    if classes.contains("focus-ring") || classes.contains("disabled:") {
        let shared = classes
            .split_whitespace()
            .filter(|class| class.rsplit(':').next() != Some("focus-ring"))
            .map(|class| class.strip_prefix("disabled:").unwrap_or(class))
            .collect::<Vec<_>>()
            .join(" ");

        let shared = LitStr::new(&shared, expression.span());

        View::validate_class_literal(&syn::parse_quote!(#shared))?;
    } else {
        View::validate_class_literal(expression)?;
    }

    Ok(Some((
        classes,
        attribute_span(element, "class").unwrap_or_else(Span::call_site),
    )))
}

fn style_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;

    let Some((classes, span)) = class_literals(element)? else {
        return Ok(quote!(#rake::portable::Style::default()));
    };

    let location = location(span, rake);

    let utilities = classes.split_whitespace().map(|class| {
        let class = LitStr::new(class, Span::call_site());

        quote!(#rake::portable::UtilityUse::new(#class, #location))
    });

    Ok(quote! {
        #rake::portable::Style::from_utilities(&[#(#utilities),*])
    })
}

fn kind_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;

    let kind = match element.kind() {
        ElementKind::Container(_) | ElementKind::Inline => match element.display_name() {
            "section" => quote!(#rake::portable::ElementKind::Section),
            "article" => quote!(#rake::portable::ElementKind::Article),
            "nav" => quote!(#rake::portable::ElementKind::Nav),
            "header" => quote!(#rake::portable::ElementKind::Header),
            "footer" => quote!(#rake::portable::ElementKind::Footer),
            "main" => quote!(#rake::portable::ElementKind::Main),
            "aside" => quote!(#rake::portable::ElementKind::Aside),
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
        _ if element.display_name() == "label" => quote!(#rake::portable::ElementKind::Span),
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

fn direction(lower: &Lower<'_>, element: &Element) -> TokenStream {
    let rake = lower.rake;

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

/// The literal text of an element whose children are all literal text.
fn literal_text(element: &Element) -> Option<String> {
    let text: Option<Vec<_>> = element
        .children
        .iter()
        .map(|child| match child {
            Node::Text(text) => Some(text.value()),
            _ => None,
        })
        .collect();

    text.filter(|text| !text.is_empty())
        .map(|text| text.join(" "))
}

const ROLES: [(&str, &str); 17] = [
    ("button", "Button"),
    ("checkbox", "Checkbox"),
    ("switch", "Switch"),
    ("link", "Link"),
    ("heading", "Heading"),
    ("list", "List"),
    ("listitem", "ListItem"),
    ("article", "Article"),
    ("group", "Group"),
    ("textbox", "TextBox"),
    ("tab", "Tab"),
    ("navigation", "Navigation"),
    ("banner", "Banner"),
    ("contentinfo", "ContentInfo"),
    ("main", "Main"),
    ("complementary", "Complementary"),
    ("alert", "Alert"),
];

fn role_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;

    let Some(expression) = attribute(element, "role") else {
        return Ok(quote!(::core::option::Option::None));
    };

    let Some(name) = literal_string(expression) else {
        return Ok(quote!(::core::option::Option::Some(#expression)));
    };

    let Some((_, variant)) = ROLES.iter().find(|(role, _)| *role == name) else {
        let known = ROLES.map(|(role, _)| role).join(", ");

        return Err(syn::Error::new_spanned(
            expression,
            format!("unknown portable role `{name}`; expected one of {known}"),
        ));
    };

    let variant = Ident::new(variant, expression.span());

    Ok(quote!(::core::option::Option::Some(#rake::portable::Role::#variant)))
}

/// An authored value as a `Bound`: a literal is fixed, anything else follows
/// the signals it reads. An inline GPUI render already follows them.
fn bound_tokens(lower: &Lower<'_>, expression: &Expr, value: TokenStream) -> TokenStream {
    let rake = lower.rake;
    let cx = lower.cx;

    let literal = matches!(expression, Expr::Lit(_));

    let bound = if literal || lower.inline {
        quote!(#rake::portable::Bound::Fixed(#value))
    } else {
        quote!(#rake::portable::Bound::computed(move |#cx| {
            let _ = &#cx;
            #value
        }))
    };

    quote!(::core::option::Option::Some(#bound))
}

fn state_tokens(lower: &Lower<'_>, element: &Element, name: &str) -> TokenStream {
    attribute(element, name).map_or_else(
        || quote!(::core::option::Option::None),
        |expression| bound_tokens(lower, expression, quote!(#expression)),
    )
}

/// The text of the elements `aria-labelledby` names.
fn labelled_by(lower: &Lower<'_>, element: &Element) -> syn::Result<Option<String>> {
    let Some(expression) = attribute(element, "aria-labelledby") else {
        return Ok(None);
    };

    let ids = literal_string(expression).ok_or_else(|| {
        syn::Error::new_spanned(expression, "portable aria-labelledby requires literal ids")
    })?;

    let labels = ids
        .split_whitespace()
        .map(|id| {
            lower.labels.get(id).cloned().flatten().ok_or_else(|| {
                syn::Error::new_spanned(
                    expression,
                    format!(
                        "portable aria-labelledby needs one element with id=\"{id}\" and literal text in this view!; use aria-label={{…}} for a computed name"
                    ),
                )
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;

    Ok(Some(labels.join(" ")))
}

/// The `aria_label` and `semantics` fields shared by both specs.
fn semantic_fields(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;
    let labelled_by = labelled_by(lower, element)?;
    let aria_label = attribute(element, "aria-label");

    let mut label = labelled_by.clone();
    let mut name = quote!(::core::option::Option::None);

    if labelled_by.is_none()
        && let Some(expression) = aria_label
    {
        match literal_string(expression) {
            Some(literal) => label = Some(literal),
            None => {
                name = bound_tokens(
                    lower,
                    expression,
                    quote!(::std::string::ToString::to_string(&(#expression))),
                );
            }
        }
    }

    let label = label.map_or_else(
        || quote!(::core::option::Option::None),
        |label| {
            let literal = LitStr::new(&label, proc_macro2::Span::call_site());

            quote!(::core::option::Option::Some(::std::string::String::from(#literal)))
        },
    );

    let role = role_tokens(lower, element)?;
    let checked = state_tokens(lower, element, "aria-checked");
    let disabled = state_tokens(lower, element, "disabled");
    let expanded = state_tokens(lower, element, "aria-expanded");
    let selected = state_tokens(lower, element, "aria-selected");

    Ok(quote! {
        aria_label: #label,
        semantics: #rake::portable::Semantics {
            role: #role,
            name: #name,
            checked: #checked,
            disabled: #disabled,
            expanded: #expanded,
            selected: #selected,
        },
    })
}

pub(super) fn spec_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;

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

    let style = style_tokens(lower, element)?;
    let direction = direction(lower, element);
    let kind = kind_tokens(lower, element)?;
    let semantics = semantic_fields(lower, element)?;
    let location = location(element.tag.span(), rake);

    Ok(quote! {
        #rake::portable::ContainerSpec {
            kind: #kind,
            #id
            #class
            style: #style,
            direction: #direction,
            #semantics
            location: #location,
        }
    })
}

pub(super) fn button_spec_tokens(
    lower: &Lower<'_>,
    element: &Element,
    label: &str,
) -> syn::Result<TokenStream> {
    let rake = lower.rake;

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

    let style = style_tokens(lower, element)?;
    let semantics = semantic_fields(lower, element)?;
    let location = lower.locate(element.tag.span());
    let label = LitStr::new(label, proc_macro2::Span::call_site());

    Ok(quote! {
        #rake::portable::ButtonSpec {
            #id
            label: ::std::string::String::from(#label),
            computed_label: ::core::option::Option::None,
            #class
            style: #style,
            #semantics
            location: #location,
        }
    })
}

/// What every portable button needs, whatever it holds.
fn check_button(element: &Element) -> syn::Result<()> {
    if !element
        .attributes
        .iter()
        .any(|attribute| attribute.name == "on:click")
    {
        return Err(syn::Error::new_spanned(
            &element.tag,
            "portable buttons require on:click",
        ));
    }

    for attribute in &element.attributes {
        if attribute.name.starts_with("gpui:") {
            return Err(syn::Error::new(
                attribute.span,
                "gpui: hooks need a concrete GPUI render; use `view!(gpui setup => …)` there, or the `<native>` element inside a backend-generic component",
            ));
        }
    }

    Ok(())
}

fn input_spec_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let rake = lower.rake;

    let id = attribute(element, "id").map_or_else(
        || quote!(::core::option::Option::None),
        |expression| quote!(::core::option::Option::Some(::std::string::ToString::to_string(&(#expression)))),
    );

    // A placeholder is no name, so one cannot be optional.
    let aria = match labelled_by(lower, element)? {
        Some(label) => label,
        None => attribute(element, "aria-label")
            .and_then(literal_string)
            .ok_or_else(|| {
                syn::Error::new_spanned(
                    &element.tag,
                    "portable inputs require a literal aria-label or aria-labelledby",
                )
            })?,
    };

    let placeholder = attribute(element, "placeholder").map_or_else(
        || quote!(::std::string::String::new()),
        |expression| quote!(::std::string::ToString::to_string(&(#expression))),
    );

    let class = class_literals(element)?.map_or_else(
        || quote!(::core::option::Option::None),
        |(classes, _)| {
            let literal = LitStr::new(&classes, Span::call_site());

            quote!(::core::option::Option::Some(::std::string::String::from(#literal)))
        },
    );

    let style = style_tokens(lower, element)?;
    let location = lower.locate(element.tag.span());

    Ok(quote! {
        #rake::portable::TextInputSpec {
            id: #id,
            aria_label: ::core::option::Option::Some(::std::string::String::from(#aria)),
            placeholder: #placeholder,
            class: #class,
            style: #style,
            location: #location,
        }
    })
}

/// Whether a class decides where an element puts its children.
pub(super) fn lays_out_children(class: &str) -> bool {
    matches!(
        class,
        "flex-row" | "flex-col" | "flex-wrap" | "flex-nowrap" | "flex-wrap-reverse"
    ) || class.starts_with("gap-")
        || class.starts_with("items-")
        || class.starts_with("justify-")
}

/// The `ListLayout` a keyed list directly inside `element` follows. `None` for
/// a plain column, which is what such a list already is.
fn list_layout(lower: &Lower<'_>, element: &Element) -> Option<TokenStream> {
    let rake = lower.rake;

    let row = matches!(element.kind(), ElementKind::Paragraph | ElementKind::Inline)
        && element.display_name() != "br";

    let (classes, span) = attribute(element, "class")
        .and_then(literal_string)
        .zip(attribute_span(element, "class"))
        .unwrap_or_else(|| (String::new(), element.tag.span()));

    let location = location(span, rake);

    let utilities: Vec<_> = classes
        .split_whitespace()
        .filter(|class| lays_out_children(class))
        .map(|class| {
            let class = LitStr::new(class, Span::call_site());

            quote!(#rake::portable::UtilityUse::new(#class, #location))
        })
        .collect();

    if utilities.is_empty() && !row {
        return None;
    }

    let direction = if row { quote!(Row) } else { quote!(Column) };

    Some(quote! {
        #rake::portable::ListLayout {
            direction: #rake::portable::Direction::#direction,
            style: #rake::portable::Style::from_utilities(&[#(#utilities),*]),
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

/// Gives a zero- or one-argument handler the portable `(event, cx)` shape.
pub(super) fn adapt_handler(expression: &Expr, cx: &Ident) -> syn::Result<TokenStream> {
    match closure_arity(expression) {
        Some(0) => Ok(quote!(move |_event, #cx| {
            let _ = &#cx;
            (#expression)()
        })),
        Some(1) => Ok(quote!(move |_event, #cx| (#expression)(#cx))),
        Some(2) | None => Ok(quote!(#expression)),
        Some(_) => Err(syn::Error::new_spanned(
            expression,
            "three-argument GPUI handlers are not portable; use a portable `(event, cx)` handler or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
        )),
    }
}

/// The portable `on:` attributes and the `EventHandlers` field of each.
const EVENTS: &[(&str, &str)] = &[
    ("on:click", "on_click"),
    ("on:secondary-click", "on_secondary_click"),
    ("on:key-down", "on_key_down"),
    ("on:key-up", "on_key_up"),
    ("on:pointer-down", "on_pointer_down"),
    ("on:pointer-up", "on_pointer_up"),
    ("on:pointer-enter", "on_pointer_enter"),
    ("on:pointer-leave", "on_pointer_leave"),
    ("on:focus", "on_focus"),
    ("on:blur", "on_blur"),
    ("on:input", "on_input"),
    ("on:change", "on_change"),
];

fn event_field(name: &str) -> Option<&'static str> {
    EVENTS
        .iter()
        .find(|(event, _)| *event == name)
        .map(|(_, field)| *field)
}

/// Why `event` cannot be heard on an element of `kind`, if it cannot.
fn misplaced_event(event: &str, kind: ElementKind) -> Option<&'static str> {
    let focusable = matches!(kind, ElementKind::Button | ElementKind::Input);

    match event {
        "on:focus" | "on:blur" if !focusable => Some(
            "on:focus and on:blur are portable only on <button> and <input>, the elements every backend can focus",
        ),
        "on:input" | "on:change" if kind != ElementKind::Input => {
            Some("on:input and on:change report a text field's value; put them on <input>")
        }
        "on:click" if kind == ElementKind::Input => Some(
            "an <input> has no on:click; listen with on:focus, or on:pointer-down for the press itself",
        ),
        _ => None,
    }
}

/// Whether a handler is `cx.listener(…)`, GPUI's `Context` method. `cx` may be
/// spelled like the view's context or `cx`; neutral contexts have no listener.
fn builds_listener(attribute: &Attribute, context: &Ident) -> bool {
    let AttributeValue::Expression(expression) = &attribute.value else {
        return false;
    };

    let Expr::MethodCall(call) = expression.as_ref() else {
        return false;
    };

    call.method == "listener"
        && matches!(&*call.receiver, Expr::Path(path)
            if path.path.is_ident("cx") || path.path.is_ident(context))
}

/// The attributes only `<input>` accepts.
const INPUT_ATTRIBUTES: &[&str] = &["value", "placeholder", "disabled"];

/// The role and state attributes of every other element.
const CONTROL_ATTRIBUTES: &[&str] = &[
    "role",
    "disabled",
    "aria-checked",
    "aria-expanded",
    "aria-selected",
];

pub(super) fn events_tokens(lower: &Lower<'_>, element: &Element) -> syn::Result<TokenStream> {
    let cx = lower.cx;
    let rake = lower.rake;
    let kind = element.kind();

    for attribute in &element.attributes {
        if attribute.action().is_some() {
            return Err(syn::Error::new(
                attribute.span,
                "typed GPUI actions are not portable; use portable events or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
            ));
        }

        let name = attribute.name.as_str();

        if name.starts_with("on:") && builds_listener(attribute, cx) {
            return Err(syn::Error::new(
                attribute.span,
                "`cx.listener` builds a GPUI handler, which is not portable; use an `(event, cx)` closure that writes signals, `gpui:on-click={cx.listener(…)}` in a `view!(gpui setup => …)` view, or the per-node native embed escape hatch (the `<native>` element in a concrete backend context)",
            ));
        }

        if let Some(message) = misplaced_event(name, kind) {
            return Err(syn::Error::new(attribute.span, message));
        }

        let portable = matches!(name, "id" | "class" | "aria-label" | "aria-labelledby")
            || event_field(name).is_some()
            || (kind == ElementKind::Input && INPUT_ATTRIBUTES.contains(&name))
            || (kind != ElementKind::Input && CONTROL_ATTRIBUTES.contains(&name))
            || (lower.inline && kind != ElementKind::Input && name.starts_with("gpui:"));

        if !portable {
            let escape = match name {
                name if name.starts_with("gpui:") && kind == ElementKind::Input => {
                    "a portable <input> takes no gpui: hooks; embed `rake_ui::input::Input` with <native> for the full GPUI field"
                }
                name if name.starts_with("gpui:") => {
                    "gpui: hooks need a concrete GPUI render; use `view!(gpui setup => …)` there, or the `<native>` element inside a backend-generic component"
                }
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

    let mut fields = TokenStream::new();

    for attribute in &element.attributes {
        let Some(field) = event_field(&attribute.name) else {
            continue;
        };

        let handler = adapt_handler(attribute.expression()?, cx)?;
        let field = Ident::new(field, attribute.span);

        fields.extend(
            quote!(#field: ::core::option::Option::Some(::std::boxed::Box::new(#handler)),),
        );
    }

    if fields.is_empty() {
        return Ok(quote!(::core::default::Default::default()));
    }

    Ok(quote! {
        #rake::portable::EventHandlers {
            #fields
            ..::core::default::Default::default()
        }
    })
}

impl<'a> Lower<'a> {
    pub(super) fn element(&mut self, element: &Element) -> syn::Result<Expanded> {
        match element.kind() {
            ElementKind::Container(_)
            | ElementKind::List
            | ElementKind::ListItem
            | ElementKind::Paragraph
            | ElementKind::Heading(_)
            | ElementKind::Inline => self.container(element),
            ElementKind::Button => self.button(element),
            ElementKind::Input => self.input(element),
            ElementKind::Native => self.native(element),
            ElementKind::Component => self.component(element, false),
            _ if element.display_name() == "label" => self.container(element),
            other => Err(syn::Error::new_spanned(
                &element.tag,
                format!(
                    "{other:?} elements are outside the portable vocabulary; use the per-node native embed escape hatch (the `<native>` element in a concrete backend context)"
                ),
            )),
        }
    }

    fn container(&mut self, element: &Element) -> syn::Result<Expanded> {
        if self.inline {
            return self.inline_container(element).map(Expanded::single);
        }

        let rake = self.rake;
        let param = self.param;
        let cx = self.cx;
        let spec = spec_tokens(self, element)?;
        let events = events_tokens(self, element)?;
        let layout = list_layout(self, element);
        let outer = std::mem::replace(&mut self.list_layout, layout);
        let children = self.expanded_children(&element.children);

        self.list_layout = outer;

        let vec = self.children_vec(&children?);

        Ok(Expanded::single(quote! {{
            let __rake_children = #vec;
            <#param as #rake::portable::Backend>::container(
                &mut *#cx,
                #spec,
                __rake_children,
                #events,
                ::core::default::Default::default(),
            )
        }}))
    }

    fn native(&mut self, element: &Element) -> syn::Result<Expanded> {
        let rake = self.rake;
        let param = self.param;

        let expression =
            element.native_expression("backend-specific", "the backend-native view")?;

        Ok(Expanded::single(if self.inline {
            quote!(#rake::gpui::IntoElement::into_any_element(#expression))
        } else {
            quote!(<#param as #rake::portable::Backend>::embed_native(move || #expression))
        }))
    }

    fn button(&mut self, element: &Element) -> syn::Result<Expanded> {
        if self.inline {
            return self.inline_button(element).map(Expanded::single);
        }

        if element.children.iter().any(|node| self.is_markup(node)) {
            return self.markup_button(element);
        }

        let rake = self.rake;
        let param = self.param;
        let cx = self.cx;
        let mut label = String::new();
        // The label's pieces in order, used once one of them is computed.
        let mut parts = Vec::new();
        let mut computed = false;

        for node in &element.children {
            match node {
                Node::Text(text) => {
                    label.push_str(&text.value());
                    parts.push(quote!(__rake_label.push_str(#text);));
                }
                Node::Expression(expression) => {
                    computed = true;
                    parts.push(quote_spanned! {expression.span()=>
                        __rake_label.push_str(&#rake::portable::text_value(&(#expression)));
                    });
                }
                _ => unreachable!("a button with markup is lowered by `markup_button`"),
            }
        }

        check_button(element)?;

        let events = events_tokens(self, element)?;
        let mut spec = button_spec_tokens(self, element, if computed { "" } else { &label })?;

        if computed {
            spec = quote! {
                #spec.with_computed_label(#rake::portable::Bound::computed(move |#cx| {
                    let _ = &#cx;
                    let mut __rake_label = ::std::string::String::new();
                    #(#parts)*
                    __rake_label
                }))
            };
        }

        Ok(Expanded::single(quote! {
            <#param as #rake::portable::Backend>::button(
                #cx,
                #spec,
                #events,
                ::core::default::Default::default(),
            )
        }))
    }

    /// Whether a button child is more than a piece of the button's label.
    fn is_markup(&self, node: &Node) -> bool {
        match node {
            Node::Text(_) => false,
            Node::Expression(expression) => self
                .children
                .is_some_and(|children| is_children_reference(expression, children)),
            _ => true,
        }
    }

    /// Lowers a `<button>` with element children or control flow to
    /// `Backend::button_with_children`.
    fn markup_button(&mut self, element: &Element) -> syn::Result<Expanded> {
        let rake = self.rake;
        let param = self.param;
        let cx = self.cx;

        check_button(element)?;

        // Text inside markup names nothing on every backend.
        if attribute(element, "aria-label").is_none()
            && attribute(element, "aria-labelledby").is_none()
        {
            return Err(syn::Error::new_spanned(
                &element.tag,
                "a portable button with markup inside needs aria-label or aria-labelledby",
            ));
        }

        let events = events_tokens(self, element)?;
        let spec = button_spec_tokens(self, element, "")?;
        let layout = list_layout(self, element);
        let outer = std::mem::replace(&mut self.list_layout, layout);
        let children = self.expanded_children(&element.children);

        self.list_layout = outer;

        let vec = self.children_vec(&children?);

        let direction = direction(self, element);

        Ok(Expanded::single(quote! {{
            let __rake_children = #vec;
            <#param as #rake::portable::Backend>::button_with_children(
                &mut *#cx,
                #spec,
                #direction.unwrap_or(#rake::portable::Direction::Column),
                __rake_children,
                #events,
                ::core::default::Default::default(),
            )
        }}))
    }

    /// Lowers `<input>` to `Backend::text_input`, in both lowerings: the
    /// inline one passes its `gpui::setup` value as the backend setup.
    fn input(&mut self, element: &Element) -> syn::Result<Expanded> {
        let rake = self.rake;
        let param = self.param;
        let cx = self.cx;

        if !element.children.is_empty() {
            return Err(syn::Error::new_spanned(
                &element.tag,
                "input cannot have children",
            ));
        }

        let events = events_tokens(self, element)?;
        let spec = input_spec_tokens(self, element)?;

        let value = attribute(element, "value").ok_or_else(|| {
            syn::Error::new_spanned(
                &element.tag,
                "portable inputs require value={signal}, a Signal<String>",
            )
        })?;

        let disabled = attribute(element, "disabled")
            .map_or_else(|| quote!(false), |expression| quote!(#expression));

        // The inline lowering evaluates props against the render; the generic
        // one against the neutral context, like component props.
        let (spec, value) = if self.inline {
            (self.read(&spec), self.read(value))
        } else {
            (
                quote!({ let #cx = #cx.cx(); let _ = &#cx; #spec }),
                quote!({ let #cx = #cx.cx(); let _ = &#cx; #value }),
            )
        };

        let constructed = quote! {{
            let __rake_spec = #spec;
            let __rake_value: #rake::portable::Signal<::std::string::String> = #value;

            <#param as #rake::portable::Backend>::text_input(
                &mut *#cx,
                __rake_spec,
                __rake_value,
                move |#cx| {
                    let _ = &#cx;
                    #disabled
                },
                #events,
                ::core::default::Default::default(),
            )
        }};

        Ok(Expanded::single(if self.inline {
            quote!(#rake::gpui::IntoElement::into_any_element(#constructed))
        } else {
            constructed
        }))
    }

    /// Expands child nodes into single views or children splices.
    fn expanded_children(&mut self, nodes: &[Node]) -> syn::Result<Vec<Expanded>> {
        nodes.iter().map(|node| self.node(node)).collect()
    }

    /// Emits `let` bindings for a list of expansions followed by a
    /// `Vec<B::View>` push/extend block, returning the block tokens.
    fn children_vec(&mut self, children: &[Expanded]) -> TokenStream {
        let bindings: Vec<_> = children.iter().map(|_| self.next_binding()).collect();

        let child_tokens: Vec<_> = children.iter().map(|child| &child.tokens).collect();

        let pushes = children.iter().zip(&bindings).map(|(child, binding)| {
            if child.spread {
                quote!(__rake_views.extend(#binding);)
            } else {
                quote!(__rake_views.push(#binding);)
            }
        });

        quote! {{
            #(let #bindings = #child_tokens;)*
            let mut __rake_views = ::std::vec::Vec::new();
            #(#pushes)*
            __rake_views
        }}
    }

    fn group(&mut self, nodes: &[Node]) -> syn::Result<Expanded> {
        if nodes.len() == 1 {
            return self.node(&nodes[0]);
        }

        let rake = self.rake;

        if nodes.is_empty() {
            let location = location(Span::call_site(), self.rake);
            let param = self.param;
            let cx = self.cx;

            return Ok(Expanded::single(quote! {
                <#param as #rake::portable::Backend>::container(
                    &mut *#cx,
                    #rake::portable::ContainerSpec::absent(#location),
                    ::std::vec::Vec::new(),
                    ::core::default::Default::default(),
                    ::core::default::Default::default(),
                )
            }));
        }

        let row = quote!(#rake::portable::ListLayout {
            direction: #rake::portable::Direction::Row,
            style: ::core::default::Default::default(),
        });

        let outer = self.list_layout.replace(row);
        let children = self.expanded_children(nodes);

        self.list_layout = outer;

        let vec = self.children_vec(&children?);
        let location = location(Span::call_site(), self.rake);
        let param = self.param;
        let cx = self.cx;

        Ok(Expanded::single(quote! {{
            let __rake_children = #vec;
            <#param as #rake::portable::Backend>::container(
                &mut *#cx,
                #rake::portable::ContainerSpec {
                    kind: ::core::option::Option::Some(#rake::portable::ElementKind::Span),
                    location: #location,
                    ..::core::default::Default::default()
                },
                __rake_children,
                ::core::default::Default::default(),
                ::core::default::Default::default(),
            )
        }}))
    }

    fn node(&mut self, node: &Node) -> syn::Result<Expanded> {
        match node {
            Node::Element(element) => self.element(element),
            Node::Text(text) => {
                let location = location(text.span(), self.rake);
                let param = self.param;
                let cx = self.cx;
                let rake = self.rake;

                Ok(Expanded::single(quote! {
                    <#param as #rake::portable::Backend>::located_text(&mut *#cx, #location, #text)
                }))
            }
            Node::Expression(expression) => {
                if let Some(children) = self.children
                    && is_children_reference(expression, children)
                {
                    return Ok(Expanded::spread(quote!(#expression)));
                }

                let location = location(expression.span(), self.rake);
                let param = self.param;
                let cx = self.cx;
                let rake = self.rake;

                // Spanned, so a value that is not text is reported on itself.
                let text = quote_spanned! {expression.span()=>
                    #rake::portable::text_value(&(#expression))
                };

                Ok(Expanded::single(quote! {
                    <#param as #rake::portable::Backend>::bound_text(&mut *#cx, #location, move |#cx| {
                        let _ = &#cx;
                        #text
                    })
                }))
            }
            Node::If {
                condition,
                then_nodes,
                else_nodes,
            } => {
                let then_view = self.group(then_nodes)?.into_single()?;
                let else_view = self.group(else_nodes)?.into_single()?;

                let location = location(condition.span(), self.rake);
                let param = self.param;
                let cx = self.cx;
                let rake = self.rake;

                Ok(Expanded::single(quote! {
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
                }))
            }
            Node::For {
                pattern,
                iterator,
                children,
            } => self.for_loop(pattern, iterator, children),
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

                    let body = self.group(&arm.children)?.into_single()?;

                    bodies.extend(quote!(#pattern #guard => #body,));
                }

                let location = location(expression.span(), self.rake);
                let param = self.param;
                let cx = self.cx;
                let rake = self.rake;

                Ok(Expanded::single(quote! {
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
                }))
            }
        }
    }

    fn for_loop(
        &mut self,
        pattern: &syn::Pat,
        iterator: &Expr,
        children: &[Node],
    ) -> syn::Result<Expanded> {
        let (row, key) = keyed_row("portable ", iterator, children)?;
        let row = self.row(row)?;

        let location = location(iterator.span(), self.rake);
        let param = self.param;
        let cx = self.cx;
        let rake = self.rake;

        let (method, layout) = match &self.list_layout {
            Some(layout) => (quote!(keyed_in), quote!(#layout,)),
            None => (quote!(keyed), TokenStream::new()),
        };

        Ok(Expanded::single(quote! {
            <#param as #rake::portable::Backend>::#method(
                &mut *#cx,
                #location,
                #layout
                move |#cx| {
                    let _ = &#cx;
                    // Checked here, so an item type that cannot be keyed is
                    // reported on the loop rather than on the whole view.
                    #rake::portable::keyed_items(#iterator)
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
        }))
    }

    /// Lowers the element of one `for` row.
    pub(super) fn row(&mut self, row: &Element) -> syn::Result<TokenStream> {
        // On a component row the `id` attribute is the loop key, not a prop.
        if row.kind() == ElementKind::Component {
            self.component(row, true)?.into_single()
        } else {
            self.element(row)?.into_single()
        }
    }

    /// Lowers a component tag into a scoped `F::<B>::new(…).instantiate(…)`.
    ///
    /// Attributes become fields of the generated props struct; nested markup
    /// is collected under the caller's owner into `Children<B>`; `{..base}`
    /// becomes struct-update syntax on the props struct.
    pub(super) fn component(&mut self, element: &Element, skip_id: bool) -> syn::Result<Expanded> {
        let tag = element.tag_path();

        let Some(last) = tag.segments.last() else {
            return Err(syn::Error::new_spanned(
                tag,
                "portable component tags require a path",
            ));
        };

        if !last.arguments.is_empty() {
            return Err(syn::Error::new_spanned(
                tag,
                "portable component tags do not take generic arguments; the backend is selected by the view! selector",
            ));
        }

        let param = self.param;
        let rake = self.rake;
        let cx = self.cx;

        let mut component_path = tag.clone();

        let backend_ty: syn::Type = syn::parse2(param.clone()).map_err(|_| {
            syn::Error::new_spanned(tag, "the portable backend must be a type path")
        })?;

        component_path
            .segments
            .last_mut()
            .expect("segment checked above")
            .arguments = syn::PathArguments::AngleBracketed(syn::AngleBracketedGenericArguments {
            colon2_token: Some(syn::token::PathSep::default()),
            lt_token: Default::default(),
            args: syn::punctuated::Punctuated::from_iter([syn::GenericArgument::Type(backend_ty)]),
            gt_token: Default::default(),
        });

        let props_ident = Ident::new(&format!("{}Props", last.ident), last.ident.span());
        let mut props_path = tag.clone();

        props_path
            .segments
            .last_mut()
            .expect("segment checked above")
            .ident = props_ident;

        // What the component lays its children out as is not known here.
        let outer_layout = self.list_layout.take();

        let mut expr_fields = TokenStream::new();
        let mut markup_lets = TokenStream::new();
        let mut markup_fields = Vec::new();
        let mut children_attr = None;

        for attribute in &element.attributes {
            if skip_id && attribute.name == "id" {
                continue;
            }

            if attribute.name.starts_with("gpui:") {
                return Err(syn::Error::new(
                    attribute.span,
                    "gpui: hooks apply to built-in elements, not component tags",
                ));
            }

            if attribute.name == "children" {
                if children_attr.is_some() {
                    return Err(syn::Error::new(
                        attribute.span,
                        "duplicate children attribute on component tag",
                    ));
                }

                children_attr = Some(attribute.expression()?);

                continue;
            }

            if attribute.action().is_some() {
                return Err(syn::Error::new(
                    attribute.span,
                    "typed GPUI actions are not portable on component tags",
                ));
            }

            let field_name = if let Some(event) = attribute.name.strip_prefix("on:") {
                format!("on_{}", event.replace('-', "_"))
            } else {
                attribute.name.replace('-', "_")
            };

            syn::parse_str::<Ident>(&field_name).map_err(|_| {
                syn::Error::new(
                    attribute.span,
                    "component property names must be valid Rust identifiers",
                )
            })?;

            let field_ident = Ident::new(&field_name, attribute.span);

            match &attribute.value {
                AttributeValue::Expression(expression) => {
                    let expression = &**expression;

                    let value = if attribute.name.starts_with("on:") {
                        if event_field(&attribute.name).is_none() {
                            return Err(syn::Error::new(
                                attribute.span,
                                format!(
                                    "unsupported portable component event; supported events are {}",
                                    EVENTS
                                        .iter()
                                        .map(|(name, _)| *name)
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                ),
                            ));
                        }

                        let handler = adapt_handler(expression, cx)?;

                        quote!(::std::boxed::Box::new(#handler))
                    } else {
                        quote!(#expression)
                    };

                    expr_fields.extend(quote!(#field_ident: #value,));
                }
                AttributeValue::Markup(markup) => {
                    let binding = self.next_binding();
                    let expanded = self.element(markup)?.into_single()?;

                    markup_lets.extend(quote!(let #binding = #expanded;));
                    markup_fields.push(quote!(#field_ident: #binding,));
                }
            }
        }

        if children_attr.is_some() && !element.children.is_empty() {
            return Err(syn::Error::new(
                element.tag.span(),
                "component tags accept either a children attribute or nested markup, not both",
            ));
        }

        let defaults = element.defaults().map(|expression| quote!(..#expression,));

        // Children are collected under the caller's owner so their reactive
        // nodes and nested component scopes share the caller's pass.
        let children_let = if let Some(expression) = children_attr {
            quote! {
                let __rake_children: #rake::portable::Children<#param> = {
                    let #cx = #cx.cx();
                    let _ = &#cx;
                    ::core::convert::Into::into(#expression)
                };
            }
        } else if element.children.is_empty() {
            TokenStream::new()
        } else {
            let vec = if self.inline {
                self.child_vec(&element.children)?
            } else {
                let children = self.expanded_children(&element.children)?;

                self.children_vec(&children)
            };

            quote! {
                let __rake_children = #rake::portable::Children::new(#vec);
            }
        };

        self.list_layout = outer_layout;

        // `instantiate` scopes the instance itself (callsite + per-pass
        // occurrence), so component tags need no explicit scope here. Props
        // and children are still evaluated under the caller's owner.
        let instantiate = if children_attr.is_some() || !element.children.is_empty() {
            quote!(#component_path::new_with_children(__rake_props, __rake_children).instantiate(&mut *#cx))
        } else {
            quote!(#component_path::new(__rake_props).instantiate(&mut *#cx))
        };

        Ok(Expanded::single(quote! {{
            #markup_lets
            let __rake_props = {
                let #cx = #cx.cx();
                let _ = &#cx;
                #props_path {
                    #expr_fields
                    #(#markup_fields)*
                    #defaults
                }
            };
            #children_let
            #instantiate
        }}))
    }
}

/// The one element and the key of a `for` body; `lowering` prefixes errors.
pub(super) fn keyed_row<'a>(
    lowering: &str,
    iterator: &Expr,
    children: &'a [Node],
) -> syn::Result<(&'a Element, &'a Expr)> {
    let error = |message: &str| {
        syn::Error::new_spanned(iterator, format!("{lowering}keyed loops require {message}"))
    };

    let [child] = children else {
        return Err(error("exactly one child element"));
    };

    let Node::Element(row) = child else {
        return Err(error("an element child"));
    };

    let key = attribute(row, "id").ok_or_else(|| {
        syn::Error::new_spanned(
            &row.tag,
            format!("{lowering}keyed rows require a stable id expression"),
        )
    })?;

    Ok((row, key))
}

/// Whether `expression` is exactly the identifier `children`.
fn is_children_reference(expression: &Expr, children: &Ident) -> bool {
    let Expr::Path(path) = expression else {
        return false;
    };

    path.qself.is_none()
        && path.path.segments.len() == 1
        && path.path.segments[0].ident == *children
        && path.path.segments[0].arguments.is_empty()
}
