//! Parses HTML-like tokens and lowers them directly to GPUI builders.

use std::collections::BTreeSet;

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Expr, Ident, LitStr, Pat, Token, braced};

use self::classes::{class_methods, expression_plan, utility_plan};
use self::style_plan::StylePlan;
use self::tag::{Tag, display_name};

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackendSelection {
    Default,
    Gpui,
    Portable,
    Zgx,
}

#[derive(Clone)]
/// Parsed root of one `view!` invocation, retaining the source token spans.
pub struct View(Element, BackendSelection);

pub use layout::{Layout, LayoutKind};

/// Backend-neutral classification of a parsed element tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementKind {
    /// A layout container; semantic landmarks carry their GPUI role name while present.
    Container(Option<&'static str>),
    /// A composed paragraph.
    Paragraph,
    /// A link.
    Link,
    /// A heading with its one-based level.
    Heading(u8),
    /// A list container.
    List,
    /// A list item.
    ListItem,
    /// A button.
    Button,
    /// A single-line text field, part of the portable vocabulary only.
    Input,
    /// An image leaf.
    Image,
    /// An SVG leaf.
    Svg,
    /// A horizontal rule leaf.
    Rule,
    /// A retained backend view entity.
    Entity,
    /// An explicit backend-native embedded view.
    Native,
    /// A typed Rust component.
    Component,
    /// An inline text-formatting tag.
    Inline,
    /// A tag the shared grammar does not know.
    Unsupported,
}

impl View {
    /// Resolves reactive markup values using the named application context.
    pub fn use_reactive_context(&mut self, context: &Ident) {
        if self.0.reactive_context.is_none() {
            self.0.use_reactive_context(context);
        }
    }

    /// Rejects known root classes that an explicit cache box cannot preserve.
    ///
    /// # Errors
    /// Returns an error for positioning, visibility, or variant utilities on a literal root class.
    pub fn validate_cache_root(&self) -> syn::Result<()> {
        if let Some(attribute) = self
            .0
            .attributes
            .iter()
            .find(|attribute| attribute.name == "class")
            && let AttributeValue::Expression(expression) = &attribute.value
            && let Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(classes),
                ..
            }) = &**expression
            && classes
                .value()
                .split_whitespace()
                .any(unsupported_cache_class)
        {
            return Err(syn::Error::new_spanned(
                classes,
                "explicit caching cannot preserve positioning, hidden, or variants on the root; use cached = false",
            ));
        }

        Ok(())
    }

    #[doc = "Extracts explicit root dimensions for the experimental component cache."]
    pub fn cache_style(&self, rake: &TokenStream) -> syn::Result<Option<TokenStream>> {
        if self.0.is_component()
            || self
                .0
                .attributes
                .iter()
                .any(|attribute| attribute.name == "style" || attribute.name.starts_with("class:"))
        {
            return Ok(None);
        }

        let Some(attribute) = self
            .0
            .attributes
            .iter()
            .find(|attribute| attribute.name == "class")
        else {
            return Ok(None);
        };

        let AttributeValue::Expression(expression) = &attribute.value else {
            return Ok(None);
        };

        let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(value),
            ..
        }) = &**expression
        else {
            return Ok(None);
        };

        let classes: Vec<_> = value
            .value()
            .split_whitespace()
            .map(str::to_owned)
            .collect();

        if classes.iter().any(|class| unsupported_cache_class(class)) {
            return Ok(None);
        }

        let definite =
            |value: &str| value != "auto" && value != "min" && value != "max" && value != "fit";

        let mut width = false;
        let mut height = false;

        for class in &classes {
            if let Some(value) = class.strip_prefix("size-") {
                width = definite(value);
                height = width;
            }

            if let Some(value) = class.strip_prefix("w-") {
                width = definite(value);
            }

            if let Some(value) = class.strip_prefix("h-") {
                height = definite(value);
            }
        }

        if !width || !height {
            return Ok(None);
        }

        let layout = classes
            .iter()
            .filter(|class| {
                [
                    "w-", "h-", "size-", "min-w-", "min-h-", "max-w-", "max-h-", "grow", "shrink",
                    "basis-", "flex-", "self-", "m-", "mx-", "my-", "mt-", "mb-", "ml-", "mr-",
                ]
                .iter()
                .any(|prefix| class.starts_with(prefix))
            })
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");

        let literal = LitStr::new(&layout, value.span());
        let expression = syn::parse_quote!(#literal);
        let plan = class_methods(&expression, rake, None)?;
        let methods = plan.emit_base(&format_ident!("__style"));

        Ok(Some(quote!({
            use #rake::gpui::Styled as _;
            #rake::gpui::StyleRefinement::default() #methods
        })))
    }

    /// Marks a flex root whose minimums permit its parent to size it without content.
    pub fn stretch_root(&mut self, stretched: &Ident) -> bool {
        if !matches!(self.0.resolved, Tag::Container(_))
            || self
                .0
                .attributes
                .iter()
                .any(|a| a.name == "style" || a.name.starts_with("class:"))
        {
            return false;
        }

        let Some(classes) = self.0.literal_classes() else {
            return false;
        };

        let classes: BTreeSet<_> = classes.split_whitespace().collect();

        if !["flex-1", "min-w-0", "min-h-0"]
            .iter()
            .all(|class| classes.contains(class))
            || classes.iter().any(|class| {
                !matches!(
                    *class,
                    "flex-1" | "min-w-0" | "min-h-0" | "flex" | "flex-row" | "flex-col"
                )
            })
        {
            return false;
        }

        self.0.stretch = Some(stretched.clone());

        true
    }

    #[doc = "Forwards declared rest attributes to an interactive root."]
    pub fn forward_rest(&mut self, rest: &Ident) -> syn::Result<()> {
        if matches!(self.0.resolved, Tag::Component | Tag::Svg | Tag::Image) {
            return Err(syn::Error::new_spanned(
                &self.0.tag,
                "rest attributes require an interactive built-in root",
            ));
        }

        self.0.rest = Some(rest.clone());

        Ok(())
    }

    #[doc = "Lowers a utility literal to a style refinement for forwarded component classes."]
    pub fn attribute_style(classes: &Expr, rake: &TokenStream) -> syn::Result<TokenStream> {
        let plan = class_methods(classes, rake, None)?;

        if plan.interactive {
            return Err(syn::Error::new_spanned(
                classes,
                "forwarded class utilities must be non-interactive; put interaction styles on the component root",
            ));
        }

        let methods = plan.emit_base(&format_ident!("__style"));

        Ok(
            quote!({ use #rake::gpui::Styled as _; #rake::gpui::StyleRefinement::default() #methods }),
        )
    }

    /// Validates one literal class expression with the shared utility grammar.
    ///
    /// Backend lowerings use this for syntax validation and then decide which
    /// validated utilities their style system can represent.
    ///
    /// # Errors
    /// Returns the same utility syntax errors as the GPUI lowering.
    pub fn validate_class_literal(value: &Expr) -> syn::Result<()> {
        class_methods(value, &quote!(::rake), None).map(|_| ())
    }

    /// Reports syntax recovered inside otherwise parseable markup.
    ///
    /// Backend lowerings call this before codegen so malformed attributes and
    /// nested markup never lower partially.
    ///
    /// # Errors
    /// Returns every recovered parse error, combined in source order.
    pub fn validate_recovered(&self) -> syn::Result<()> {
        fn element_errors(element: &Element, errors: &mut Option<syn::Error>) {
            for error in &element.parse_errors {
                if let Some(errors) = errors {
                    errors.combine(error.clone());
                } else {
                    *errors = Some(error.clone());
                }
            }

            for attribute in &element.attributes {
                if let AttributeValue::Markup(markup) = &attribute.value {
                    element_errors(markup, errors);
                }
            }

            for node in &element.children {
                node_errors(node, errors);
            }
        }

        fn node_errors(node: &Node, errors: &mut Option<syn::Error>) {
            match node {
                Node::Element(element) => element_errors(element, errors),
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    for node in then_nodes.iter().chain(else_nodes) {
                        node_errors(node, errors);
                    }
                }
                Node::Match { arms, .. } => {
                    for arm in arms {
                        for node in &arm.children {
                            node_errors(node, errors);
                        }
                    }
                }
                Node::For { children, .. } => {
                    for node in children {
                        node_errors(node, errors);
                    }
                }
                Node::Text(_) | Node::Expression(_) => {}
            }
        }

        let mut errors = None;

        element_errors(&self.0, &mut errors);

        errors.map_or(Ok(()), Err)
    }

    /// Whether the invocation starts with a reactive context before the root.
    pub fn has_context_prefix(&self) -> bool {
        self.0.reactive_context.is_some()
    }

    /// Whether the invocation explicitly selects backend-generic portable construction.
    pub fn has_explicit_portable_backend(&self) -> bool {
        self.1 == BackendSelection::Portable
    }

    /// Whether the invocation explicitly selects direct GPUI construction.
    pub fn has_explicit_gpui_backend(&self) -> bool {
        self.1 == BackendSelection::Gpui
    }

    /// Whether the invocation explicitly selects concrete zgx construction.
    pub fn has_explicit_zgx_backend(&self) -> bool {
        self.1 == BackendSelection::Zgx
    }

    /// Borrows the parsed root without applying compiler recovery or lowering.
    pub fn root(&self) -> &Element {
        &self.0
    }

    /// The reactive context identifier of the `cx =>` prefix, `cx` without one.
    fn context_ident(&self) -> Ident {
        self.0
            .reactive_context()
            .cloned()
            .unwrap_or_else(|| Ident::new("cx", Span::call_site()))
    }

    /// Borrows source layout, rejecting recovered attribute syntax errors.
    ///
    /// # Errors
    /// Returns the first recovered syntax error, including errors in nested markup.
    pub fn layout(&self) -> syn::Result<&Layout> {
        self.0.layout.validate()?;

        Ok(&self.0.layout)
    }
}

fn unsupported_cache_class(class: &str) -> bool {
    let class = class.trim_start_matches('-');

    matches!(class, "absolute" | "relative" | "hidden")
        || class.contains(':')
        || ["inset-", "top-", "right-", "bottom-", "left-"]
            .iter()
            .any(|prefix| class.starts_with(prefix))
}

#[derive(Clone)]
/// A parsed element, including component properties and control-flow children.
pub struct Element {
    /// Original Rust path spelling of the tag.
    pub tag: syn::Path,
    resolved: Tag,
    reactive_context: Option<Ident>,
    rest: Option<Ident>,
    stretch: Option<Ident>,
    display_name: String,
    self_closing: bool,
    /// Named attributes in source order.
    pub attributes: Vec<Attribute>,
    /// Children in source order.
    pub children: Vec<Node>,
    parse_errors: Vec<syn::Error>,
    defaults: Option<Expr>,
    layout: Layout,
}

#[derive(Clone)]
/// A named attribute with its original source span.
pub struct Attribute {
    /// Attribute name, including hyphens and event prefixes.
    pub name: String,
    action: Option<syn::Path>,
    /// Source span of the attribute name.
    pub span: Span,
    /// Parsed property value.
    pub value: AttributeValue,
}

#[derive(Clone)]
/// A Rust expression or markup-valued component property.
pub enum AttributeValue {
    /// Embedded Rust expression.
    Expression(Box<Expr>),
    /// Nested element passed to a component.
    Markup(Box<Element>),
}

impl Attribute {
    /// Borrows the typed action path written in `on:action={...}` syntax, if any.
    pub fn action(&self) -> Option<&syn::Path> {
        self.action.as_ref()
    }

    /// Borrows a Rust expression attribute value, rejecting nested markup properties.
    ///
    /// # Errors
    /// Returns an error when the value is markup rather than a Rust expression.
    pub fn expression(&self) -> syn::Result<&Expr> {
        match &self.value {
            AttributeValue::Expression(value) => Ok(value),
            AttributeValue::Markup(_) => Err(syn::Error::new(
                self.span,
                "markup property values are supported only on components",
            )),
        }
    }
}

#[derive(Clone)]
/// A parsed child or Rust control-flow construct.
pub enum Node {
    /// Pattern-based selection of children.
    Match {
        /// Rust expression selecting the branch.
        expression: Expr,
        /// Match arms in source order.
        arms: Vec<MatchArm>,
    },
    /// Nested element.
    Element(Element),
    /// Quoted or normalized unquoted literal text.
    Text(LitStr),
    /// Embedded Rust expression.
    Expression(Expr),
    /// Conditional children.
    If {
        /// Rust branch condition.
        condition: Expr,
        /// Children of the true branch.
        then_nodes: Vec<Node>,
        /// Children of the false branch.
        else_nodes: Vec<Node>,
    },
    /// Repeated children with a Rust pattern and iterator.
    For {
        /// Rust pattern introducing bindings.
        pattern: Pat,
        /// Rust iterator expression.
        iterator: Expr,
        /// Children in source order.
        children: Vec<Node>,
    },
}

#[derive(Clone)]
/// A pattern, optional guard, and markup body of a match arm.
pub struct MatchArm {
    /// Rust pattern introducing bindings.
    pub pattern: Pat,
    /// Optional Rust match guard.
    pub guard: Option<Expr>,
    /// Children in source order.
    pub children: Vec<Node>,
}

enum ParsedAttribute {
    Named(Attribute),
    Defaults(Expr, Span),
}

#[derive(Default)]
struct Diagnostics(Option<syn::Error>);

impl Diagnostics {
    #[cfg(test)]
    fn finish(mut self, result: syn::Result<TokenStream>) -> syn::Result<TokenStream> {
        let root = match result {
            Ok(root) => root,
            Err(error) => {
                self.push(error);

                TokenStream::new()
            }
        };

        self.0.map_or(Ok(root), Err)
    }

    fn push(&mut self, error: syn::Error) {
        if let Some(errors) = &mut self.0 {
            errors.combine(error);
        } else {
            self.0 = Some(error);
        }
    }
}

impl Parse for View {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let zgx = if input.peek(Ident) && input.peek2(Token![=>]) {
            let fork = input.fork();
            let selector = fork.parse::<Ident>()?;

            if selector == "zgx" {
                input.parse::<Ident>()?;
                input.parse::<Token![=>]>()?;

                true
            } else {
                false
            }
        } else {
            false
        };

        let backend = if !zgx && input.peek(Ident) && input.peek2(Ident) && input.peek3(Token![=>])
        {
            let backend = input.parse::<Ident>()?;

            if backend != "gpui" && backend != "portable" {
                return Err(syn::Error::new_spanned(
                    backend,
                    "explicit view backends are `gpui` for concrete GPUI construction or `portable` for backend-generic construction",
                ));
            }

            Some(backend)
        } else {
            None
        };

        let context = if input.peek(Ident) && input.peek2(Token![=>]) {
            let context = input.parse::<Ident>()?;

            input.parse::<Token![=>]>()?;

            Some(context)
        } else {
            None
        };

        let mut root = Element::parse(input)?;

        if let Some(context) = context {
            root.use_reactive_context(&context);
        }

        if !input.is_empty() {
            return Err(input.error("view! requires exactly one root element"));
        }

        let backend = if zgx {
            BackendSelection::Zgx
        } else {
            backend.map_or(BackendSelection::Default, |backend| {
                if backend == "portable" {
                    BackendSelection::Portable
                } else {
                    BackendSelection::Gpui
                }
            })
        };

        Ok(Self(root, backend))
    }
}

impl Parse for Element {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let start = input.cursor();

        input.parse::<Token![<]>()?;
        let tag = input.call(syn::Path::parse_mod_style)?;
        let tag_name = display_name(&tag);
        let resolved = Tag::resolve(&tag);
        let mut attributes = Vec::new();
        let mut names = BTreeSet::new();
        let mut parse_errors = Vec::new();
        let mut defaults = None;

        let mut opening_layout = vec![Layout::capture(
            LayoutKind::Literal,
            start,
            input,
            Vec::new(),
        )];

        while !input.peek(Token![>]) && !input.peek(Token![/]) {
            if input.is_empty() {
                return Err(input.error("expected `>` after attributes"));
            }

            let attribute_start = input.cursor();
            let mut parsed = parse_attribute(input, resolved);
            let mut parts = Vec::new();

            if let Ok(ParsedAttribute::Named(Attribute {
                value: AttributeValue::Markup(element),
                ..
            })) = &mut parsed
            {
                parts.push(std::mem::take(&mut element.layout));
            }

            opening_layout.push(Layout::capture(
                LayoutKind::Attribute,
                attribute_start,
                input,
                parts,
            ));

            match parsed {
                Ok(ParsedAttribute::Defaults(value, span)) => {
                    if resolved != Tag::Component {
                        parse_errors.push(syn::Error::new(
                            span,
                            "default fields are supported only on components",
                        ));
                    } else if !input.peek(Token![>]) && !input.peek(Token![/]) {
                        parse_errors.push(syn::Error::new(
                            span,
                            "component defaults must be the last attribute",
                        ));
                    } else if defaults.is_some() {
                        parse_errors.push(syn::Error::new(span, "duplicate component defaults"));
                    } else {
                        defaults = Some(value);
                    }
                }
                Ok(ParsedAttribute::Named(attribute)) => {
                    if names.insert(attribute.name.clone()) {
                        attributes.push(attribute);
                    } else {
                        parse_errors.push(syn::Error::new(
                            attribute.span,
                            format!("duplicate attribute `{}`", attribute.name),
                        ));
                    }
                }
                Err(error) => {
                    parse_errors.push(error);

                    while !input.is_empty() && !input.peek(Token![>]) && !input.peek(Token![/]) {
                        if input.peek(syn::token::Brace) {
                            let fork = input.fork();
                            let _: proc_macro2::TokenTree = fork.parse()?;

                            if !fork.peek(Token![=]) {
                                break;
                            }

                            // A dynamic name such as class:{name}={value} is one
                            // invalid attribute, not two shorthand properties.
                            input.parse::<proc_macro2::TokenTree>()?;
                            input.parse::<Token![=]>()?;

                            if !input.is_empty() && !input.peek(Token![>]) && !input.peek(Token![/])
                            {
                                input.parse::<proc_macro2::TokenTree>()?;
                            }

                            continue;
                        }

                        let fork = input.fork();

                        if let Ok(name) = fork.call(Ident::parse_any)
                            && (fork.peek(Token![=])
                                || fork.peek(Token![:])
                                || fork.peek(Token![-])
                                || boolean_attribute(resolved, &name.to_string()))
                        {
                            break;
                        }

                        input.parse::<proc_macro2::TokenTree>()?;
                    }
                }
            }
        }

        let opening_end = input.cursor();
        let self_closing = input.peek(Token![/]);

        if self_closing {
            input.parse::<Token![/]>()?;
        }

        let opening: Token![>] = input.parse()?;

        opening_layout.push(Layout::capture(
            LayoutKind::Literal,
            opening_end,
            input,
            Vec::new(),
        ));
        let opening_layout = Layout::capture(LayoutKind::Opening, start, input, opening_layout);
        let mut layout_children = vec![opening_layout];
        let mut children = Vec::new();
        let mut previous = opening.span();

        if !self_closing {
            while !(input.peek(Token![<]) && input.peek2(Token![/])) {
                if input.is_empty() {
                    return Err(syn::Error::new(
                        tag.span(),
                        format!("missing closing </{tag_name}>"),
                    ));
                }

                layout_children.push(text::push_node(input, &mut children, &mut previous)?);
            }

            let closing_start = input.cursor();

            input.parse::<Token![<]>()?;
            input.parse::<Token![/]>()?;
            let closing = input.call(syn::Path::parse_mod_style)?;

            if quote!(#closing).to_string() != quote!(#tag).to_string() {
                return Err(syn::Error::new(
                    closing.span(),
                    format!("expected closing </{tag_name}>"),
                ));
            }

            input.parse::<Token![>]>()?;
            layout_children.push(Layout::capture(
                LayoutKind::Closing,
                closing_start,
                input,
                Vec::new(),
            ));
        }

        let mut layout = Layout::capture(LayoutKind::Element, start, input, layout_children);

        layout.errors = parse_errors.clone();

        Ok(Self {
            tag,
            resolved,
            reactive_context: None,
            rest: None,
            stretch: None,
            display_name: tag_name,
            self_closing,
            attributes,
            children,
            parse_errors,
            defaults,
            layout,
        })
    }
}

fn parse_attribute(input: ParseStream<'_>, tag: Tag) -> syn::Result<ParsedAttribute> {
    if input.peek(syn::token::Brace) {
        let content;

        braced!(content in input);

        if content.peek(Token![..]) {
            let dots: Token![..] = content.parse()?;
            let expression = content.parse()?;

            if !content.is_empty() {
                let error = content.error("expected one component defaults expression");
                let _: TokenStream = content.parse()?;

                return Err(error);
            }

            return Ok(ParsedAttribute::Defaults(expression, dots.span()));
        }

        let name = content.call(Ident::parse_any)?;

        if !content.is_empty() {
            let error = content.error("prop shorthand requires a bare identifier");
            let _: TokenStream = content.parse()?;

            return Err(error);
        }

        return Ok(ParsedAttribute::Named(Attribute {
            span: name.span(),
            name: name.to_string(),
            action: None,
            value: AttributeValue::Expression(syn::parse_quote!(#name)),
        }));
    }

    let name = input.call(Ident::parse_any)?;
    let span = name.span();
    let mut name = name.to_string();
    let mut action = None;

    if input.peek(Token![:]) {
        input.parse::<Token![:]>()?;

        if name == "class" {
            name.push(':');
            name.push_str(&parse_class_name(input)?);
        } else if name == "gpui" {
            name.push(':');
            name.push_str(&input.call(Ident::parse_any)?.to_string());
        } else if name == "on" {
            let path = input.call(syn::Path::parse_mod_style)?;

            name = format!("on:{}", display_name(&path));

            if path
                .segments
                .last()
                .is_some_and(|segment| segment.ident.to_string().starts_with(char::is_uppercase))
            {
                action = Some(path);
            }
        } else {
            return Err(syn::Error::new(
                span,
                "typed actions use on:Action={handler}",
            ));
        }
    }

    while action.is_none() && input.peek(Token![-]) {
        input.parse::<Token![-]>()?;
        name.push('-');
        let part = if input.peek(syn::LitInt) {
            input.parse::<syn::LitInt>()?.to_string()
        } else {
            input.call(Ident::parse_any)?.to_string()
        };

        name.push_str(&part);
    }

    let value = if !input.peek(Token![=]) {
        if !boolean_attribute(tag, &name) {
            return Err(syn::Error::new(
                span,
                format!("attribute `{name}` requires a value"),
            ));
        }

        AttributeValue::Expression(syn::parse_quote!(true))
    } else {
        input.parse::<Token![=]>()?;

        if input.peek(LitStr) {
            AttributeValue::Expression(Box::new(Expr::Lit(syn::ExprLit {
                attrs: Vec::new(),
                lit: syn::Lit::Str(input.parse()?),
            })))
        } else if input.peek(syn::token::Brace) {
            let fork = input.fork();
            let content;

            braced!(content in fork);

            // Qualified Rust paths such as <T as Trait>::value() stay expressions.
            let expression = content.fork();

            let markup = content.peek(Token![<])
                && !(expression.parse::<Expr>().is_ok() && expression.is_empty());

            if markup {
                let content;

                braced!(content in input);
                let element = match content.parse() {
                    Ok(element) => element,
                    Err(error) => {
                        let _: TokenStream = content.parse()?;

                        return Err(error);
                    }
                };

                if !content.is_empty() {
                    let error = content.error("markup properties require exactly one root element");
                    let _: TokenStream = content.parse()?;

                    return Err(error);
                }

                if tag != Tag::Component {
                    return Err(syn::Error::new(
                        span,
                        "markup property values are supported only on components",
                    ));
                }

                AttributeValue::Markup(Box::new(element))
            } else {
                AttributeValue::Expression(Box::new(parse_expression_block(input)?))
            }
        } else {
            return Err(
                input.error("attribute values must be quoted strings or {Rust expressions}")
            );
        }
    };

    Ok(ParsedAttribute::Named(Attribute {
        name,
        action,
        span,
        value,
    }))
}

fn boolean_attribute(tag: Tag, name: &str) -> bool {
    tag == Tag::Component
        || matches!(
            name,
            "select-text"
                | "disabled"
                | "wrap"
                | "ellipsis"
                | "tab-navigation"
                | "aria-expanded"
                | "aria-checked"
                | "aria-selected"
                | "gpui:tab-navigation"
        )
}

fn parse_class_name(input: ParseStream<'_>) -> syn::Result<String> {
    let mut name = String::new();

    if input.peek(Token![-]) {
        input.parse::<Token![-]>()?;
        name.push('-');
    }

    loop {
        if input.peek(syn::token::Bracket) {
            let content;

            syn::bracketed!(content in input);
            let tokens: TokenStream = content.parse()?;

            name.push('[');
            name.push_str(&tokens.to_string().replace(' ', ""));
            name.push(']');
        } else if input.peek(syn::LitFloat) {
            name.push_str(&input.parse::<syn::LitFloat>()?.to_string());
        } else if input.peek(syn::LitInt) {
            name.push_str(&input.parse::<syn::LitInt>()?.to_string());
        } else {
            name.push_str(&input.call(Ident::parse_any)?.to_string());
        }

        if !(input.peek(Token![-]) || input.peek(Token![:]) || input.peek(Token![/])) {
            break;
        }

        let punctuation: proc_macro2::Punct = input.parse()?;

        name.push(punctuation.as_char());

        if punctuation.as_char() == ':' && input.peek(Token![-]) {
            input.parse::<Token![-]>()?;
            name.push('-');
        }
    }

    Ok(name)
}

impl Parse for Node {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        Self::parse_layout(input).map(|(node, _)| node)
    }
}

impl Node {
    fn parse_layout(input: ParseStream<'_>) -> syn::Result<(Self, Layout)> {
        let start = input.cursor();

        if input.peek(Token![<]) {
            let mut element: Element = input.parse()?;
            let layout = std::mem::take(&mut element.layout);

            return Ok((Self::Element(element), layout));
        }

        if input.peek(LitStr) {
            let text = input.parse()?;

            return Ok((
                Self::Text(text),
                Layout::capture(LayoutKind::Literal, start, input, Vec::new()),
            ));
        }

        if input.peek(syn::token::Brace) {
            let expression = parse_expression_block(input)?;

            return Ok((
                Self::Expression(expression),
                Layout::capture(LayoutKind::Rust, start, input, Vec::new()),
            ));
        }

        if input.peek(Token![match]) && text::starts_control(input) {
            input.parse::<Token![match]>()?;
            let expression = input.call(Expr::parse_without_eager_brace)?;
            let header = Layout::capture(LayoutKind::Header, start, input, Vec::new());
            let block_start = input.cursor();
            let content;

            braced!(content in input);
            let mut arms = Vec::new();
            let mut arm_layouts = Vec::new();

            while !content.is_empty() {
                let arm_start = content.cursor();
                let pattern = content.call(Pat::parse_multi_with_leading_vert)?;

                let guard = if content.peek(Token![if]) {
                    content.parse::<Token![if]>()?;

                    Some(content.call(Expr::parse_without_eager_brace)?)
                } else {
                    None
                };

                content.parse::<Token![=>]>()?;
                let header = Layout::capture(LayoutKind::Header, arm_start, &content, Vec::new());
                let (children, body) = parse_nodes(&content)?;
                let mut parts = vec![header, body];

                if content.peek(Token![,]) {
                    let comma_start = content.cursor();

                    content.parse::<Token![,]>()?;
                    parts.push(Layout::capture(
                        LayoutKind::Literal,
                        comma_start,
                        &content,
                        Vec::new(),
                    ));
                }

                arm_layouts.push(Layout::capture(
                    LayoutKind::Flow,
                    arm_start,
                    &content,
                    parts,
                ));
                arms.push(MatchArm {
                    pattern,
                    guard,
                    children,
                });
            }

            let block = Layout::capture(LayoutKind::Block, block_start, input, arm_layouts);
            let layout = Layout::capture(LayoutKind::Flow, start, input, vec![header, block]);

            return Ok((Self::Match { expression, arms }, layout));
        }

        if input.peek(Token![if]) && text::starts_control(input) {
            input.parse::<Token![if]>()?;
            let condition = input.call(Expr::parse_without_eager_brace)?;

            let mut parts = vec![Layout::capture(
                LayoutKind::Header,
                start,
                input,
                Vec::new(),
            )];

            let (then_nodes, body) = parse_nodes(input)?;

            parts.push(body);
            let mut else_nodes = Vec::new();

            if input.peek(Token![else]) {
                let else_start = input.cursor();

                input.parse::<Token![else]>()?;
                parts.push(Layout::capture(
                    LayoutKind::Literal,
                    else_start,
                    input,
                    Vec::new(),
                ));

                if input.peek(Token![if]) {
                    let (node, layout) = Self::parse_layout(input)?;

                    else_nodes.push(node);
                    parts.push(layout);
                } else {
                    let (nodes, layout) = parse_nodes(input)?;

                    else_nodes = nodes;
                    parts.push(layout);
                }
            }

            let layout = Layout::capture(LayoutKind::Flow, start, input, parts);

            return Ok((
                Self::If {
                    condition,
                    then_nodes,
                    else_nodes,
                },
                layout,
            ));
        }

        if input.peek(Token![for]) && text::starts_control(input) {
            input.parse::<Token![for]>()?;
            let pattern = input.call(Pat::parse_single)?;

            input.parse::<Token![in]>()?;
            let iterator = input.call(Expr::parse_without_eager_brace)?;
            let header = Layout::capture(LayoutKind::Header, start, input, Vec::new());
            let (children, body) = parse_nodes(input)?;
            let layout = Layout::capture(LayoutKind::Flow, start, input, vec![header, body]);

            return Ok((
                Self::For {
                    pattern,
                    iterator,
                    children,
                },
                layout,
            ));
        }

        let text = text::parse(input)?;

        Ok((
            Self::Text(text),
            Layout::capture(LayoutKind::Text, start, input, Vec::new()),
        ))
    }
}

fn parse_nodes(input: ParseStream<'_>) -> syn::Result<(Vec<Node>, Layout)> {
    let start = input.cursor();
    let content;

    braced!(content in input);
    let mut nodes = Vec::new();
    let mut layouts = Vec::new();
    let mut previous = content.span();

    while !content.is_empty() {
        layouts.push(text::push_node(&content, &mut nodes, &mut previous)?);
    }

    Ok((
        nodes,
        Layout::capture(LayoutKind::Block, start, input, layouts),
    ))
}

fn parse_expression_block(input: ParseStream<'_>) -> syn::Result<Expr> {
    let block: syn::Block = input.parse()?;

    if let [syn::Stmt::Expr(expression, None)] = block.stmts.as_slice() {
        return Ok(expression.clone());
    }

    Ok(Expr::Block(syn::ExprBlock {
        attrs: Vec::new(),
        label: None,
        block,
    }))
}

fn require_loop_ids(nodes: &[Node]) -> syn::Result<()> {
    for node in nodes {
        match node {
            Node::Element(element)
                if !matches!(element.resolved, Tag::Entity | Tag::Svg)
                    && element.attribute("id").is_none() =>
            {
                return Err(syn::Error::new(
                    element.tag.span(),
                    "element roots in a for loop require an explicit stable id",
                ));
            }
            Node::If {
                then_nodes,
                else_nodes,
                ..
            } => {
                require_loop_ids(then_nodes)?;
                require_loop_ids(else_nodes)?;
            }
            Node::Match { arms, .. } => {
                for arm in arms {
                    require_loop_ids(&arm.children)?;
                }
            }
            Node::For { children, .. } => require_loop_ids(children)?,
            Node::Text(text) => return Err(loop_text_error(text.span())),
            Node::Expression(expression) => return Err(loop_text_error(expression.span())),
            _ => {}
        }
    }

    Ok(())
}

fn loop_text_error(span: Span) -> syn::Error {
    syn::Error::new(
        span,
        "text and expressions in a for loop require an element wrapper with an explicit stable id",
    )
}

impl View {
    fn emit(&self, rake: &TokenStream) -> syn::Result<TokenStream> {
        let root = self.0.expand(rake, &mut 0)?;
        let theme = theme::used(&self.0).map(|span| theme::binding(span, rake));

        Ok(quote!({
            use #rake::gpui::prelude::{
                FluentBuilder as _, InteractiveElement as _, ParentElement as _,
                StatefulInteractiveElement as _, Styled as _, StyledImage as _,
            };
            #theme
            #root
        }))
    }
}

impl Element {
    /// Returns the backend-neutral tag classification.
    pub fn kind(&self) -> ElementKind {
        match self.resolved {
            Tag::Container(role) => ElementKind::Container(role),
            Tag::Paragraph => ElementKind::Paragraph,
            Tag::Link => ElementKind::Link,
            Tag::Heading(level) => ElementKind::Heading(level),
            Tag::List => ElementKind::List,
            Tag::ListItem => ElementKind::ListItem,
            Tag::Button => ElementKind::Button,
            Tag::Input => ElementKind::Input,
            Tag::Image => ElementKind::Image,
            Tag::Svg => ElementKind::Svg,
            Tag::Rule => ElementKind::Rule,
            Tag::Entity => ElementKind::Entity,
            Tag::Native => ElementKind::Native,
            Tag::Component => ElementKind::Component,
            Tag::Inline => ElementKind::Inline,
            Tag::Unsupported => ElementKind::Unsupported,
        }
    }

    /// Borrows the authored Rust-style tag path.
    pub fn tag_path(&self) -> &syn::Path {
        &self.tag
    }

    /// Returns the tag spelling shown in diagnostics.
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Whether this element used the self-closing form.
    pub fn is_self_closing(&self) -> bool {
        self.self_closing
    }

    /// Borrows the component defaults expression, when authored.
    pub fn defaults(&self) -> Option<&Expr> {
        self.defaults.as_ref()
    }

    /// Borrows the reactive context identifier written before the root, if any.
    pub fn reactive_context(&self) -> Option<&Ident> {
        self.reactive_context.as_ref()
    }

    /// Whether this element starts an inline text flow.
    pub fn composes_text(&self) -> bool {
        self.resolved.composes_text()
    }

    fn is_component(&self) -> bool {
        self.resolved == Tag::Component
    }

    fn use_reactive_context(&mut self, context: &Ident) {
        fn visit(nodes: &mut [Node], context: &Ident) {
            for node in nodes {
                match node {
                    Node::Element(element) => element.use_reactive_context(context),
                    Node::If {
                        then_nodes,
                        else_nodes,
                        ..
                    } => {
                        visit(then_nodes, context);
                        visit(else_nodes, context);
                    }
                    Node::Match { arms, .. } => {
                        for arm in arms {
                            visit(&mut arm.children, context);
                        }
                    }
                    Node::For { children, .. } => visit(children, context),
                    Node::Text(_) | Node::Expression(_) => {}
                }
            }
        }

        self.reactive_context = Some(context.clone());

        for attribute in &mut self.attributes {
            if let AttributeValue::Markup(element) = &mut attribute.value {
                element.use_reactive_context(context);
            }
        }

        visit(&mut self.children, context);
    }

    fn resolve_value(&self, ty: TokenStream, value: &Expr, rake: &TokenStream) -> TokenStream {
        self.reactive_context.as_ref().map_or_else(
            || quote!(#value),
            |cx| quote!(#rake::__private::Value::<#ty>::resolve(#value, &*#cx)),
        )
    }

    fn resolve_into(&self, ty: TokenStream, value: &Expr, rake: &TokenStream) -> TokenStream {
        self.reactive_context.as_ref().map_or_else(
            || quote!(#value),
            |cx| quote!(#rake::__private::IntoAttribute::<#ty>::resolve_into(#value, &*#cx)),
        )
    }

    fn literal_classes(&self) -> Option<String> {
        let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(classes),
            ..
        }) = self.attribute("class")?.expression().ok()?
        else {
            return None;
        };

        Some(classes.value())
    }

    fn has_stretch_box(&self) -> bool {
        if !cfg!(feature = "reactive")
            || !matches!(self.resolved, Tag::Container(_))
            || self.rest.is_some()
            || self
                .attributes
                .iter()
                .any(|a| a.name == "style" || a.name.starts_with("class:"))
        {
            return false;
        }

        let Some(classes) = self.literal_classes() else {
            return false;
        };

        let mut width = false;
        let mut height = false;

        for class in classes.split_whitespace() {
            let length = |prefix: &str| {
                class.strip_prefix(prefix).is_some_and(|value| {
                    value
                        .parse::<f32>()
                        .is_ok_and(|value| value.is_finite() && value > 0.)
                })
            };

            match class {
                "flex" | "flex-col" | "flex-row" | "items-stretch" => (),
                _ if length("size-") => {
                    width = true;
                    height = true;
                }
                _ if length("w-") => width = true,
                _ if length("h-") => height = true,
                _ => return false,
            }
        }

        width && height
    }

    /// Finds one named attribute.
    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
    }

    fn required_attribute(&self, name: &str) -> syn::Result<&Attribute> {
        self.attribute(name).ok_or_else(|| {
            let (_, message) = self
                .resolved
                .required_attributes()
                .iter()
                .find(|(required, _)| *required == name)
                .expect("tag defines the required attribute");

            syn::Error::new(self.tag.span(), message)
        })
    }

    /// The one expression child of a `<native>` element. Every emitter shares
    /// the rule; `specific` and `evaluating_to` name its backend in errors.
    fn native_expression(&self, specific: &str, evaluating_to: &str) -> syn::Result<&Expr> {
        if !self.attributes.is_empty() {
            return Err(syn::Error::new(
                self.tag.span(),
                format!(
                    "native accepts no attributes; place {specific} construction in its expression"
                ),
            ));
        }

        match self.children.as_slice() {
            [Node::Expression(expression)] => Ok(expression),
            [] => Err(syn::Error::new(
                self.tag.span(),
                format!("native requires one expression evaluating to {evaluating_to}"),
            )),
            _ => Err(syn::Error::new(
                self.tag.span(),
                "native requires exactly one expression child",
            )),
        }
    }

    fn reject_leaf_children(&self) -> syn::Result<()> {
        if let Some(message) = self.resolved.leaf_message()
            && !self.children.is_empty()
        {
            return Err(syn::Error::new(self.tag.span(), message));
        }

        Ok(())
    }

    fn expand(&self, rake: &TokenStream, next: &mut usize) -> syn::Result<TokenStream> {
        if self.resolved == Tag::Input {
            self.reject_leaf_children()?;

            return Err(syn::Error::new(
                self.tag.span(),
                "<input> is portable vocabulary; use it in a `view!(gpui setup => …)` view or a `#[rake::component]`, or embed `rake_ui::input::Input` with <native> here",
            ));
        }

        if self.resolved == Tag::Entity {
            let index = *next;

            *next += 1;
            let element = self.expand_entity(rake)?;
            let definition = self.inspection_definition(rake, index);

            return Ok(quote!(#rake::__private::inspection!(
                #element,
                |__rake_entity| #rake::__private::view_inspect_component(__rake_entity, #definition,
                |entity| Some(#rake::gpui::ElementId::View(entity.entity_id())))
            )));
        }

        if self.resolved == Tag::Native {
            let expression =
                self.native_expression("backend-specific", "the backend-native view")?;

            return Ok(quote!(#expression));
        }

        if self.is_component() {
            return self.expand_component(rake, next);
        }

        let index = *next;

        *next += 1;
        let node = format_ident!("__rake_view_element_{index}", span = Span::mixed_site());
        let siblings = format_ident!("__rake_view_children_{index}", span = Span::mixed_site());
        let disabled = format_ident!("__rake_view_disabled_{index}", span = Span::mixed_site());
        let mapped = format_ident!("__rake_view_builder_{index}", span = Span::mixed_site());
        let is_button = self.resolved.supports_disabled();
        let mut setup = TokenStream::new();

        if let Some(attribute) = self.attribute("disabled")
            && !is_button
        {
            return Err(syn::Error::new(
                attribute.span,
                "disabled is supported only on button",
            ));
        }

        if is_button {
            let value = self
                .attribute("disabled")
                .map(Attribute::expression)
                .transpose()?;

            let value = value.map_or_else(
                || quote!(false),
                |value| {
                    if self.reactive_context.is_some() {
                        self.resolve_value(quote!(bool), value, rake)
                    } else if cfg!(feature = "reactive") {
                        quote!(#rake::__private::Value::<bool>::resolve(#value, cx))
                    } else {
                        quote!(#value)
                    }
                },
            );

            let forwarded = self.rest.as_ref().map(|rest| quote!(|| #rest.disabled));

            setup.extend(quote!(let #disabled: bool = #value #forwarded;));
        }

        let id = self
            .attribute("id")
            .map(Attribute::expression)
            .transpose()?;

        let id = id.map_or_else(
            || {
                quote_spanned!(self.tag.span()=> concat!(
                    "rake::view:", file!(), ":", line!(), ":", column!(), ":", #index
                ))
            },
            |value| quote!(#value),
        );

        let mut builder = self.base_builder(&id, rake)?;

        if self.resolved.auto_label()
            && self.attribute("aria-label").is_none()
            && !self.children.is_empty()
        {
            let labels: Option<Vec<_>> = self
                .children
                .iter()
                .map(|child| match child {
                    Node::Text(text) => Some(text.value()),
                    _ => None,
                })
                .collect();

            if let Some(labels) = labels {
                let label = labels.join(" ");

                builder.extend(quote!(.aria_label(#label)));
            }
        }

        builder = self.apply_attributes(builder, rake, index, &disabled, &mapped, &mut setup)?;

        if let Some(rest) = &self.rest {
            let disabled = if is_button {
                quote!(#disabled)
            } else {
                quote!(false)
            };

            let hover = self.attribute("on:hover").is_none();
            let drag = self.attribute("on:drag").is_none();

            builder.extend(quote!(.map(|root| #rest.apply(root, #disabled, #hover, #drag))));
        }

        if let Some(stretched) = &self.stretch {
            builder.extend(quote!(.when(#stretched, |root| root.size_full())));
        }

        builder = self.apply_focus(builder, rake, &disabled, &mapped)?;

        if self.resolved.composes_text() {
            let paragraph = self.expand_paragraph(builder, rake, next)?;
            let output = self.inspect_output(paragraph, rake, index);

            return Ok(quote!({ #setup #output }));
        }

        let children = if let [Node::Element(child)] = self.children.as_slice()
            && child.is_component()
            && self.has_stretch_box()
        {
            let component = child.expand_component(rake, next)?;

            quote!({
                use #rake::reactive::ConstrainComponent as _;
                let mut component = #rake::reactive::ComponentChild(Some(#component));
                #siblings.push(&mut #node, (&mut component).constrain());
            })
        } else {
            expand_children_into(&self.children, &node, &siblings, rake, next)?
        };

        let output = if self.children.is_empty() {
            builder
        } else {
            quote!({
                let mut #node = #builder;
                let mut #siblings = #rake::__private::ViewChildren::default();
                #children
                #node
            })
        };

        let output = self.inspect_output(output, rake, index);

        Ok(quote!({ #setup #output }))
    }

    fn base_builder(&self, id: &TokenStream, rake: &TokenStream) -> syn::Result<TokenStream> {
        Ok(match self.resolved {
            Tag::Container(role) => {
                let mut builder = quote!(#rake::gpui::div().id(#id).flex().flex_col());

                if let Some(role) = role {
                    let role = format_ident!("{role}");

                    builder.extend(quote!(.role(#rake::gpui::accesskit::Role::#role)));
                }

                builder
            }
            Tag::Paragraph | Tag::Link => {
                quote!(#rake::gpui::div().id(#id).flex().flex_col().min_w_0()
                .whitespace_normal().role(#rake::gpui::accesskit::Role::Paragraph))
            }
            Tag::Heading(level) => {
                let level = level as usize;

                let size = match level {
                    1 => 30.0_f32,
                    2 => 24.0,
                    3 => 20.0,
                    _ => 16.0,
                };

                quote!(#rake::gpui::div().id(#id).flex().flex_col()
                    .role(#rake::gpui::accesskit::Role::Heading).aria_level(#level)
                    .text_size(#rake::gpui::px(#size)).font_weight(#rake::gpui::FontWeight::BOLD)
                    .min_w_0().whitespace_normal())
            }
            Tag::List => quote!(#rake::gpui::div().id(#id).flex().flex_col()
                .role(#rake::gpui::accesskit::Role::List)),
            Tag::ListItem => quote!(#rake::gpui::div().id(#id).flex().flex_col()
                .role(#rake::gpui::accesskit::Role::ListItem)),
            Tag::Button => {
                quote!(#rake::__private::view_button_base(#id).flex().items_center().justify_center()
                .role(#rake::gpui::accesskit::Role::Button).cursor_pointer())
            }
            Tag::Svg => {
                let path = self.required_attribute("path")?;

                self.reject_leaf_children()?;

                let path =
                    self.resolve_into(quote!(#rake::gpui::SharedString), path.expression()?, rake);

                quote!(#rake::__private::view_svg(#path))
            }
            Tag::Rule => {
                self.reject_leaf_children()?;

                quote!(#rake::gpui::div().id(#id).w_full().h(#rake::gpui::px(1.)))
            }
            Tag::Image => {
                let source = self.required_attribute("src")?;

                self.required_attribute("alt")?;

                self.reject_leaf_children()?;

                let source =
                    self.resolve_into(quote!(#rake::gpui::ImageSource), source.expression()?, rake);

                quote!(#rake::__private::view_image(#source, #id))
            }
            _ => {
                return Err(syn::Error::new(
                    self.tag.span(),
                    format!("unsupported view element <{}>", self.display_name),
                ));
            }
        })
    }

    fn apply_attributes(
        &self,
        mut builder: TokenStream,
        rake: &TokenStream,
        index: usize,
        disabled: &Ident,
        mapped: &Ident,
        setup: &mut TokenStream,
    ) -> syn::Result<TokenStream> {
        let is_button = self.resolved.supports_disabled();
        let mut variants = StylePlan::default();

        for (position, attribute) in self.attributes.iter().enumerate() {
            let value = attribute.expression()?;

            if attribute.name == "message-key" {
                let valid = if let Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(key),
                    ..
                }) = value
                {
                    let key = key.value();
                    let mut bytes = key.bytes();

                    bytes
                        .next()
                        .is_some_and(|first| first.is_ascii_alphabetic())
                        && bytes
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                } else {
                    false
                };

                if !valid {
                    return Err(syn::Error::new(
                        attribute.span,
                        "message-key expects a literal Fluent message identifier",
                    ));
                }

                continue;
            }

            if self.resolved == Tag::Svg
                && !matches!(
                    attribute.name.as_str(),
                    "path" | "class" | "style" | "aria-label" | "aria-description"
                )
                && !attribute.name.starts_with("class:")
            {
                return Err(syn::Error::new(
                    attribute.span,
                    "svg supports path, class, conditional classes, style, aria-label and aria-description; put identity, focus and events on a surrounding element",
                ));
            }

            if self.resolved == Tag::Image
                && matches!(
                    attribute.name.as_str(),
                    "role" | "aria-keyshortcuts" | "aria-expanded"
                )
            {
                return Err(syn::Error::new(
                    attribute.span,
                    "images expose their role and label through alt; this attribute requires a container or button",
                ));
            }

            if let Some(action) = &attribute.action {
                let handler = quote!(.on_action::<#action>(#value));

                let handler = if is_button {
                    quote!(.when(!#disabled, |#mapped| #mapped #handler))
                } else {
                    handler
                };

                builder.extend(quote_spanned!(attribute.span=> #handler));
                continue;
            }

            if events::is_event(&attribute.name) {
                let method = events::expand(attribute, rake, index)?;

                let method = if is_button {
                    quote!(.when(!#disabled, |#mapped| #mapped #method))
                } else {
                    method
                };

                builder.extend(quote_spanned!(attribute.span=> #method));
                continue;
            }

            if attribute.name == "class"
                && !matches!(self.resolved, Tag::Paragraph | Tag::Heading(_))
                && matches!(value, Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(text), .. }) if text.value().split_whitespace().any(|class| class == "select-text"))
            {
                return Err(syn::Error::new(
                    attribute.span,
                    "select-text belongs on paragraphs and headings",
                ));
            }

            if attribute.name == "class:select-text" {
                return Err(syn::Error::new(
                    attribute.span,
                    "use select-text={condition} on paragraphs and headings",
                ));
            }

            if attribute.name == "class" || attribute.name.starts_with("class:") {
                let mut plan = if let Some(class) = attribute.name.strip_prefix("class:") {
                    utility_plan(class, attribute.span, rake, is_button.then_some(disabled))?
                } else if matches!(
                    value,
                    Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(_),
                        ..
                    })
                ) {
                    class_methods(value, rake, is_button.then_some(disabled))?
                } else {
                    let selector = format_ident!(
                        "__rake_class_branch_{index}_{position}",
                        span = Span::mixed_site()
                    );

                    setup.extend(quote!(let #mapped = #builder;));
                    builder = quote!(#mapped);

                    expression_plan(value, rake, is_button.then_some(disabled), &selector, setup)?
                };

                if plan.interactive && self.resolved == Tag::Svg {
                    return Err(syn::Error::new(
                        attribute.span,
                        "SVG interaction classes require a surrounding container",
                    ));
                }

                if attribute.name.starts_with("class:") {
                    let condition = format_ident!(
                        "__rake_class_cond_{index}_{position}",
                        span = Span::mixed_site()
                    );

                    // Evaluate preceding attributes before binding this condition.
                    let value = self.resolve_value(quote!(bool), value, rake);

                    setup.extend(quote!(let #mapped = #builder; let #condition: bool = #value;));
                    builder = quote!(#mapped);
                    plan.gate(&condition, setup);
                }

                builder.extend(plan.emit_base(mapped));
                plan.base.clear();
                variants.extend(plan, attribute.span)?;
                continue;
            }

            if attribute.name.starts_with("gpui:") {
                return Err(syn::Error::new(
                    attribute.span,
                    format!(
                        "`{}` belongs to `view!(gpui setup => …)`; plain view! takes the attribute without the gpui: prefix",
                        attribute.name
                    ),
                ));
            }

            let method = match attribute.name.as_str() {
                "id" => continue,
                "disabled" | "focus" | "tabindex" | "tab-navigation" => continue,
                "src" if self.resolved == Tag::Image => continue,
                "path" if self.resolved == Tag::Svg => continue,
                "alt" if self.resolved == Tag::Image => {
                    let value = self.resolve_into(quote!(#rake::gpui::SharedString), value, rake);

                    quote!(.aria_label(#value))
                }
                "aria-label" if self.resolved == Tag::Link => TokenStream::new(),
                "aria-label" | "aria-description" | "aria-keyshortcuts" => {
                    let method = format_ident!("{}", attribute.name.replace('-', "_"));
                    let value = self.resolve_into(quote!(#rake::gpui::SharedString), value, rake);

                    quote!(.#method(#value))
                }
                "aria-expanded" => {
                    let value = self.resolve_value(quote!(bool), value, rake);

                    quote!(.aria_expanded(#value))
                }
                "role" => {
                    let value =
                        self.resolve_value(quote!(#rake::gpui::accesskit::Role), value, rake);

                    quote!(.role(#value))
                }
                "key-context" => quote!(.key_context(#value)),
                "scroll" => {
                    require_borrowed_place(value, "scroll")?;

                    quote!(.track_scroll(#value))
                }
                "select-text" if matches!(self.resolved, Tag::Paragraph | Tag::Heading(_)) => {
                    TokenStream::new()
                }
                "href" if self.resolved == Tag::Link => TokenStream::new(),
                "wrap" if self.resolved.composes_text() => {
                    let value = self.resolve_value(quote!(bool), value, rake);

                    quote!(.when_else(#value,
                        |#mapped| #mapped.whitespace_normal(),
                        |#mapped| #mapped.whitespace_nowrap()))
                }
                "ellipsis" if self.resolved.composes_text() => {
                    let value = self.resolve_value(quote!(bool), value, rake);

                    quote!(.when(#value, |#mapped| #mapped.overflow_hidden().text_ellipsis()))
                }
                "max-lines" if self.resolved.composes_text() => {
                    let limit =
                        format_ident!("__rake_paragraph_limit_{index}", span = Span::mixed_site());

                    let value = self.resolve_value(quote!(usize), value, rake);

                    quote!(.line_clamp({ let #limit: usize = #value; #limit.max(1) }))
                }
                "style" => quote!(.map(#value)),
                "tooltip" => quote!(.tooltip(#value)),
                _ => {
                    return Err(syn::Error::new(
                        attribute.span,
                        format!(
                            "unsupported attribute `{}` on <{}>",
                            attribute.name, self.display_name
                        ),
                    ));
                }
            };

            builder.extend(quote_spanned!(attribute.span=> #method));
        }

        for attribute in self
            .attributes
            .iter()
            .filter(|attribute| attribute.name == "style")
        {
            let value = attribute.expression()?;
            let calls = style_calls(quote!(#value));

            for variant in variants.variants.keys() {
                if calls.contains(variant.method()) {
                    return Err(syn::Error::new_spanned(
                        value,
                        format!(
                            "`{}:` classes and `.{}(..)` in style both set GPUI's single {} style; move one into the other",
                            variant.name(),
                            variant.method(),
                            variant.name()
                        ),
                    ));
                }
            }
        }

        builder.extend(variants.emit_variants(mapped, rake));

        Ok(builder)
    }

    fn apply_focus(
        &self,
        mut builder: TokenStream,
        rake: &TokenStream,
        disabled: &Ident,
        mapped: &Ident,
    ) -> syn::Result<TokenStream> {
        let is_button = self.resolved.supports_disabled();

        let focus = self
            .attribute("focus")
            .map(Attribute::expression)
            .transpose()?;

        if let Some(focus) = focus {
            require_borrowed_place(focus, "focus")?;
        }

        let tabindex = self
            .attribute("tabindex")
            .map(Attribute::expression)
            .transpose()?;

        let tabindex = tabindex.map(|value| self.resolve_value(quote!(isize), value, rake));

        let optional_index = tabindex
            .as_ref()
            .map_or_else(|| quote!(None), |value| quote!(Some(#value)));

        if !is_button {
            if let Some(focus) = focus {
                builder = quote!(#rake::__private::view_focus(#builder, #focus, #optional_index));
            } else if let Some(value) = tabindex {
                builder = quote!(#rake::__private::view_tab_index(#builder, #value));
            }
        }

        if let Some(navigation) = self.attribute("tab-navigation") {
            let value = self.resolve_value(quote!(bool), navigation.expression()?, rake);

            builder.extend(quote!(.when(#value, |#mapped| #mapped.on_key_down(#rake::__private::view_tab_navigation))));
        }

        if is_button {
            let focus = focus.map_or_else(|| quote!(None), |value| quote!(Some((#value).clone())));

            builder =
                quote!(#rake::__private::view_button(#builder, #disabled, #focus, #optional_index));
        }

        Ok(builder)
    }

    fn expand_entity(&self, rake: &TokenStream) -> syn::Result<TokenStream> {
        self.reject_leaf_children()?;

        for attribute in &self.attributes {
            if attribute.name != "entity" {
                return Err(syn::Error::new(
                    attribute.span,
                    "view accepts only entity={&stored_entity}; put styles and IDs on a surrounding element",
                ));
            }
        }

        let entity = self.required_attribute("entity")?;

        let value = entity.expression()?;

        require_borrowed_place(value, "entity")?;

        Ok(quote_spanned!(entity.span=> #rake::__private::view_entity(#value)))
    }
}

fn style_calls(tokens: TokenStream) -> BTreeSet<String> {
    let tokens = tokens.into_iter().collect::<Vec<_>>();
    let mut calls = BTreeSet::new();

    for window in tokens.windows(3) {
        if matches!(&window[0], proc_macro2::TokenTree::Punct(p) if p.as_char() == '.')
            && let proc_macro2::TokenTree::Ident(name) = &window[1]
            && matches!(&window[2], proc_macro2::TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Parenthesis)
        {
            calls.insert(name.to_string());
        }
    }

    for token in tokens {
        if let proc_macro2::TokenTree::Group(group) = token {
            calls.extend(style_calls(group.stream()));
        }
    }

    calls
}

fn require_borrowed_place(value: &Expr, attribute: &str) -> syn::Result<()> {
    fn stored_place(value: &Expr) -> bool {
        match value {
            Expr::Path(_) => true,
            Expr::Field(field) => stored_place(&field.base),
            Expr::Index(index) => stored_place(&index.expr),
            Expr::Paren(paren) => stored_place(&paren.expr),
            _ => false,
        }
    }

    if let Expr::Reference(reference) = value
        && reference.mutability.is_none()
        && stored_place(&reference.expr)
    {
        return Ok(());
    }

    Err(syn::Error::new_spanned(
        value,
        format!(
            "{attribute} must borrow stored state, e.g. {attribute}={{&self.{attribute}}}; construct it once outside render"
        ),
    ))
}

fn expand_children_into(
    nodes: &[Node],
    parent: &Ident,
    siblings: &Ident,
    rake: &TokenStream,
    next: &mut usize,
) -> syn::Result<TokenStream> {
    let mut output = TokenStream::new();

    for node in nodes {
        output.extend(match node {
            Node::Element(element) => {
                let source = element.tag.span();
                let element = element.expand(rake, next)?;

                quote_spanned!(source=> #siblings.push(&mut #parent, #element);)
            }
            Node::Text(text) => {
                expand_text_child(quote!(#text), text.span(), parent, siblings, rake, next)
            }
            Node::Expression(expression) => expand_text_child(
                quote!(#expression),
                expression.span(),
                parent,
                siblings,
                rake,
                next,
            ),
            Node::If {
                condition,
                then_nodes,
                else_nodes,
            } => {
                let then_nodes = expand_children_into(then_nodes, parent, siblings, rake, next)?;
                let else_nodes = expand_children_into(else_nodes, parent, siblings, rake, next)?;

                if else_nodes.is_empty() {
                    quote!(if #condition { #then_nodes })
                } else {
                    quote!(if #condition { #then_nodes } else { #else_nodes })
                }
            }
            Node::Match { expression, arms } => {
                let arms = arms
                    .iter()
                    .map(|arm| {
                        let pattern = &arm.pattern;
                        let guard = arm.guard.as_ref().map(|guard| quote!(if #guard));

                        let body =
                            expand_children_into(&arm.children, parent, siblings, rake, next)?;

                        Ok(quote!(#pattern #guard => { #body },))
                    })
                    .collect::<syn::Result<Vec<_>>>()?;

                quote!(match #expression { #(#arms)* })
            }
            Node::For {
                pattern,
                iterator,
                children,
            } => {
                require_loop_ids(children)?;
                let children = expand_children_into(children, parent, siblings, rake, next)?;

                quote!(for #pattern in #iterator { #children })
            }
        });
    }

    Ok(output)
}

fn expand_text_child(
    value: TokenStream,
    source: Span,
    parent: &Ident,
    siblings: &Ident,
    rake: &TokenStream,
    next: &mut usize,
) -> TokenStream {
    let index = *next;

    *next += 1;

    let tag = if matches!(
        syn::parse2::<syn::Expr>(value.clone()),
        Ok(syn::Expr::Lit(_))
    ) {
        "Text"
    } else {
        "Expression"
    };

    let definition = inspection::definition(tag, source, index, TokenStream::new(), rake);

    quote_spanned!(source=> #rake::__private::inspection!(#value, |__rake_child| #rake::__private::view_inspect_child(
        &mut #siblings, &mut #parent, __rake_child, #rake::gpui::ElementId::from(("rake::view:child", #index)), #definition
    ), |__rake_child| #siblings.push_child(&mut #parent, __rake_child, #rake::gpui::ElementId::from(("rake::view:child", #index))));)
}

pub(crate) mod classes;
mod component;
mod diagnostics;
mod events;
mod gpui;
mod inspection;
mod paragraph;
pub(crate) mod portability;
mod portable;
mod style_plan;
mod tag;
mod text;
mod zgx;

#[cfg(test)]
mod tests;

pub(crate) mod preset;
pub(crate) mod theme;

mod layout;
