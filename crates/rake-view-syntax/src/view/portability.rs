//! What keeps parsed markup out of backend-generic code.
//!
//! Every verdict comes from the portable lowering itself, asked about one tag
//! or attribute at a time, so a report cannot drift from what compiles.

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::Ident;
use syn::spanned::Spanned;

use super::portable::{Lower, attribute as expression_of, keyed_row};
use super::{Attribute, AttributeValue, Element, ElementKind, Node, View};

/// One construct backend-generic code cannot take as written.
#[derive(Clone, Debug)]
pub struct PortabilityIssue {
    /// The tag, attribute or loop the issue is about.
    pub span: Span,
    /// Whether the markup still compiles, and loses something when it runs.
    pub degrades: bool,
    /// What is wrong and what replaces it.
    pub message: String,
}

impl View {
    /// Lists everything that keeps this markup out of a `B: Backend`
    /// component. An empty list means the portable lowering accepts it; the
    /// Rust expressions inside are not type-checked.
    pub fn portability_issues(&self) -> Vec<PortabilityIssue> {
        if let Err(errors) = self.validate_recovered() {
            return errors.into_iter().map(blocking).collect();
        }

        let rake = quote!(::rake);
        let param = quote!(B);
        let cx = self.context_ident();

        let mut audit = Audit {
            rake: &rake,
            param: &param,
            cx: &cx,
            root: self.root(),
            issues: Vec::new(),
        };

        audit.element(self.root());

        // The whole-tree answer, for a rule that no single probe reaches.
        if audit.issues.iter().all(|issue| issue.degrades)
            && let Err(error) = self.expand_portable(&rake, &param)
        {
            audit.issues.push(blocking(error));
        }

        audit.issues
    }
}

fn blocking(error: syn::Error) -> PortabilityIssue {
    PortabilityIssue {
        span: error.span(),
        degrades: false,
        message: error.to_string(),
    }
}

struct Audit<'a> {
    rake: &'a TokenStream,
    param: &'a TokenStream,
    cx: &'a Ident,
    root: &'a Element,
    issues: Vec<PortabilityIssue>,
}

impl Audit<'_> {
    /// Lowers `element` alone and returns why it was refused.
    fn probe(&self, element: &Element) -> Option<String> {
        let mut lower = Lower::new(self.rake, self.param, self.cx, None);

        // `aria-labelledby` reads the ids of the whole view.
        lower.collect_labels(self.root);

        lower
            .element(element)
            .and_then(super::portable::Expanded::into_single)
            .err()
            .map(|error| error.to_string())
    }

    fn report(&mut self, span: Span, degrades: bool, message: String, from: usize) {
        if self.issues[from..]
            .iter()
            .all(|issue| issue.message != message)
        {
            self.issues.push(PortabilityIssue {
                span,
                degrades,
                message,
            });
        }
    }

    fn element(&mut self, element: &Element) {
        let kind = element.kind();

        // Already the escape hatch.
        if kind == ElementKind::Native {
            return;
        }

        self.tag_and_attributes(element);
        self.degradations(element);

        for attribute in &element.attributes {
            if let AttributeValue::Markup(markup) = &attribute.value {
                self.element(markup);
            }
        }

        // Children of an element the vocabulary lacks go wherever it goes.
        if !outside_vocabulary(element) {
            self.nodes(&element.children);
        }
    }

    fn tag_and_attributes(&mut self, element: &Element) {
        let from = self.issues.len();
        let mut bare = element.clone();

        bare.parse_errors.clear();
        bare.attributes.clear();

        // A button is judged by its children too.
        if element.kind() != ElementKind::Button {
            bare.children.clear();
        }

        if outside_vocabulary(element) {
            if let Some(message) = self.probe(&bare) {
                self.report(element.tag.span(), false, message, from);
            }

            return;
        }

        let required = required_attributes(element);
        let mut tag = bare.clone();

        // Stand-ins, so that a refused handler does not hide what else is wrong
        // with the tag. The authored attribute is probed on its own below.
        tag.attributes = element
            .attributes
            .iter()
            .filter(|attribute| required.contains(&attribute.name.as_str()))
            .map(|attribute| placeholder(element, &attribute.name))
            .collect();

        if let Some(message) = self.probe(&tag) {
            self.report(element.tag.span(), false, message, from);
        }

        for attribute in &element.attributes {
            let mut one = bare.clone();

            one.attributes = required
                .iter()
                .filter(|name| **name != attribute.name)
                .map(|name| placeholder(element, name))
                .collect();
            one.attributes.push(attribute.clone());

            if element.kind() == ElementKind::Button {
                one.children.clear();
            }

            if let Some(message) = self.probe(&one) {
                // A report over many files needs to say which.
                let message = message.replacen(
                    "this attribute",
                    &format!("the `{}` attribute", attribute.name),
                    1,
                );

                self.report(attribute.span, false, message, from);
            }
        }
    }

    fn degradations(&mut self, element: &Element) {
        let from = self.issues.len();

        if let ElementKind::Container(Some(role)) = element.kind()
            && role != "Article"
        {
            self.report(
                element.tag.span(),
                true,
                format!(
                    "<{}> is a plain container in portable markup; its {role} landmark is lost",
                    element.display_name()
                ),
                from,
            );
        }

        let Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(classes),
            ..
        })) = expression_of(element, "class")
        else {
            return;
        };

        for class in classes.value().split_whitespace() {
            let mut parts = class.split(':');
            let first = parts.next().unwrap_or_default();

            let Some(_) = parts.next() else {
                continue;
            };

            let state = ["hover", "active", "focus", "focus-visible", "disabled"].contains(&first);

            if !state || parts.next().is_some() {
                self.report(
                    classes.span(),
                    true,
                    format!("`{class}` is a variant backends skip with a warning"),
                    from,
                );
            }
        }
    }

    fn nodes(&mut self, nodes: &[Node]) {
        for node in nodes {
            match node {
                Node::Element(element) => self.element(element),
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    self.nodes(then_nodes);
                    self.nodes(else_nodes);
                }
                Node::Match { arms, .. } => {
                    for arm in arms {
                        self.nodes(&arm.children);
                    }
                }
                Node::For {
                    iterator, children, ..
                } => {
                    if let Err(error) = keyed_row("portable ", iterator, children) {
                        let from = self.issues.len();

                        self.report(iterator.span(), false, error.to_string(), from);
                    }

                    self.nodes(children);
                }
                Node::Text(_) | Node::Expression(_) => {}
            }
        }
    }
}

fn outside_vocabulary(element: &Element) -> bool {
    matches!(
        element.kind(),
        ElementKind::Link
            | ElementKind::Image
            | ElementKind::Svg
            | ElementKind::Rule
            | ElementKind::Entity
            | ElementKind::Unsupported
    )
}

/// The attributes without which the lowering refuses a tag outright.
fn required_attributes(element: &Element) -> &'static [&'static str] {
    match element.kind() {
        ElementKind::Button => &["on:click"],
        ElementKind::Input => &["value", "aria-label", "aria-labelledby"],
        _ => &[],
    }
}

fn placeholder(element: &Element, name: &str) -> Attribute {
    let value = match name {
        "on:click" => syn::parse_quote!(|| {}),
        "aria-labelledby" => {
            // Only the authored one resolves; a literal label stands in.
            return placeholder(element, "aria-label");
        }
        _ => syn::parse_quote!("placeholder"),
    };

    Attribute {
        name: name.to_owned(),
        action: None,
        span: element.tag.span(),
        value: AttributeValue::Expression(value),
    }
}
