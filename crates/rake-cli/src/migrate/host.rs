//! `impl Render` views, which have no component to name: what moving one to
//! `view!(gpui setup => …)` takes, and which scroll handles can go.

use std::collections::BTreeSet;
use std::ops::Range;

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use quote::ToTokens;
use rake_view_syntax::{AttributeValue, ElementKind, View};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, FnArg, ImplItem, Pat, Type};

use super::component::{elements, mentions};
use super::source::{File, Finding, Invocation, Kind};

/// One `impl Render`.
pub(super) struct Host {
    name: String,
    span: Span,
    /// The byte range of the body of `render`.
    body: Range<usize>,
    /// Whether the body calls a `set_…` of the window.
    sets_window: bool,
}

impl Host {
    pub fn contains(&self, byte: usize) -> bool {
        self.body.contains(&byte)
    }
}

fn last_segment(ty: &Type) -> Option<&syn::Ident> {
    match ty {
        Type::Path(path) => path.path.segments.last().map(|segment| &segment.ident),
        Type::Reference(reference) => last_segment(&reference.elem),
        _ => None,
    }
}

/// The GPUI `Render` implementations of a file.
pub(super) fn collect(file: &syn::File) -> Vec<Host> {
    struct Hosts(Vec<Host>);

    impl<'ast> Visit<'ast> for Hosts {
        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            visit::visit_item_impl(self, item);

            let renders = item.trait_.as_ref().is_some_and(|(_, path, _)| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Render")
            });

            let Some(name) = last_segment(&item.self_ty).filter(|_| renders) else {
                return;
            };

            self.0.extend(item.items.iter().filter_map(|member| {
                let ImplItem::Fn(method) = member else {
                    return None;
                };

                let arguments: Vec<_> = method
                    .sig
                    .inputs
                    .iter()
                    .filter_map(|argument| match argument {
                        FnArg::Typed(argument) => Some(argument),
                        FnArg::Receiver(_) => None,
                    })
                    .collect();

                // `render(&mut self, window, cx: &mut Context<Self>)`, not the
                // `Render` trait of another crate.
                let [window, context] = arguments.as_slice() else {
                    return None;
                };

                if method.sig.ident != "render"
                    || last_segment(&context.ty).is_none_or(|ty| ty != "Context")
                {
                    return None;
                }

                let sets_window = matches!(&*window.pat, Pat::Ident(pattern)
                    if calls_setter(method.block.to_token_stream(), &pattern.ident));

                Some(Host {
                    name: name.to_string(),
                    span: name.span(),
                    body: method.block.span().byte_range(),
                    sets_window,
                })
            }));
        }
    }

    let mut hosts = Hosts(Vec::new());

    hosts.visit_file(file);

    hosts.0
}

/// Whether `tokens` hold `window.set_…`.
fn calls_setter(tokens: TokenStream, window: &syn::Ident) -> bool {
    let tokens: Vec<_> = tokens.into_iter().collect();

    let here = tokens.windows(3).any(|three| {
        matches!(three, [TokenTree::Ident(receiver), TokenTree::Punct(dot), TokenTree::Ident(method)]
            if receiver == window && dot.as_char() == '.' && method.to_string().starts_with("set_"))
    });

    here || tokens.into_iter().any(|token| match token {
        TokenTree::Group(group) => calls_setter(group.stream(), window),
        _ => false,
    })
}

/// The fields of `self` that `tokens` read rather than call.
fn fields(tokens: TokenStream, found: &mut BTreeSet<String>) {
    let tokens: Vec<_> = tokens.into_iter().collect();

    for (index, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => fields(group.stream(), found),
            TokenTree::Ident(receiver) if receiver == "self" => {
                let (Some(TokenTree::Punct(dot)), Some(TokenTree::Ident(field))) =
                    (tokens.get(index + 1), tokens.get(index + 2))
                else {
                    continue;
                };

                let called = matches!(tokens.get(index + 3), Some(TokenTree::Group(group))
                    if group.delimiter() == Delimiter::Parenthesis);

                if dot.as_char() == '.' && !called {
                    found.insert(field.to_string());
                }
            }
            _ => {}
        }
    }
}

/// The plan for one plain `view!` in a `render`. `first` says whether the host
/// has no plan yet.
pub(super) fn plan(
    file: &File<'_>,
    host: &Host,
    invocation: &Invocation,
    view: &View,
    first: bool,
    generic: &BTreeSet<String>,
    scrolls: &[Scroll],
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let name = &host.name;

    if first {
        let mut message = format!(
            "`{name}` renders a plain view!: to host portable components there, add `let mut setup = {}::portable::gpui::setup(window, cx);` and write `view!(gpui setup => …)` with the changes listed for it. Its state stays on `{name}`, and utilities outside the portable subset are skipped with a warning when it runs",
            file.imports.facade(),
        );

        let mut read = BTreeSet::new();

        fields(invocation.tokens.clone(), &mut read);

        if !read.is_empty() {
            let read: Vec<_> = read.iter().map(|field| format!("`self.{field}`")).collect();

            message.push_str(&format!(
                ". The view! reads {}; a component split out of it takes those as properties or signals",
                read.join(", ")
            ));
        }

        if host.sets_window {
            message.push_str(
                ". `setup.window_effect(window, cx, value, …)` sets the window only when `value` changes",
            );
        }

        findings.push(Finding::new(host.span, Kind::Component, message));
    }

    let hosting = view.hosting();

    for rename in hosting.renames {
        let finding = match Scroll::at(scrolls, rename.span) {
            Some(scroll) => scroll.finding(),
            None => {
                let mut finding = Finding::new(
                    rename.span,
                    Kind::Manual,
                    format!("`{}` is `{}` in view!(gpui)", rename.from, rename.to),
                );

                finding.group = Some("a Render view: an attribute takes the gpui: prefix");

                finding
            }
        };

        findings.push(finding);
    }

    for issue in hosting.issues {
        let kind = if issue.degrades {
            Kind::Degrades
        } else {
            Kind::Manual
        };

        findings.push(Finding::new(issue.span, kind, issue.message));
    }

    let mut concrete = BTreeSet::new();
    let mut at = None;

    elements(view.root(), &mut |element| {
        if element.kind() == ElementKind::Component
            && let Some(segment) = element.tag_path().segments.last()
            && !generic.contains(&segment.ident.to_string())
        {
            concrete.insert(format!("`<{}>`", segment.ident));
            at.get_or_insert(element.tag.span());
        }
    });

    if let Some(at) = at {
        let tags: Vec<_> = concrete.into_iter().collect();

        let mut finding = Finding::new(
            at,
            Kind::Manual,
            format!(
                "{}: a component tag in view!(gpui) must be backend-generic; convert it with --component, or keep the GPUI one in a `{{…}}` expression",
                tags.join(", ")
            ),
        );

        finding.group = Some("a Render view: a component tag that may be GPUI-only");
        findings.push(finding);
    }

    findings
}

/// A `scroll={&…}` whose handle nothing else reads.
pub(super) struct Scroll {
    span: Span,
    handle: String,
}

impl Scroll {
    pub fn at(scrolls: &[Self], span: Span) -> Option<&Self> {
        scrolls
            .iter()
            .find(|scroll| scroll.span.start() == span.start())
    }

    pub fn finding(&self) -> Finding {
        let mut finding = Finding::new(
            self.span,
            Kind::Manual,
            format!(
                "`scroll={{&{}}}` only keeps the scroll position, since nothing else in this file uses the handle; an `overflow-y-scroll` element keeps its own on GPUI, so drop the attribute and the handle",
                self.handle
            ),
        );

        finding.group = Some("a scroll handle that only keeps the position can be dropped");

        finding
    }
}

fn is_scroll(name: &str) -> bool {
    matches!(name, "scroll" | "gpui:scroll")
}

/// The handle of `&self.name` or `&name`.
#[derive(Clone, PartialEq)]
enum Handle {
    Field(String),
    Local(String),
}

fn borrowed(expression: &Expr) -> Option<Handle> {
    let Expr::Reference(reference) = expression else {
        return None;
    };

    match &*reference.expr {
        Expr::Field(field) => {
            let syn::Member::Named(member) = &field.member else {
                return None;
            };

            matches!(&*field.base, Expr::Path(path) if path.path.is_ident("self"))
                .then(|| Handle::Field(member.to_string()))
        }
        Expr::Path(path) => path
            .path
            .get_ident()
            .map(|name| Handle::Local(name.to_string())),
        _ => None,
    }
}

/// `ScrollHandle::new()` or a default.
fn is_new_handle(expression: &Expr) -> bool {
    let Expr::Call(call) = expression else {
        return false;
    };

    let Expr::Path(path) = &*call.func else {
        return false;
    };

    let segments: Vec<_> = path
        .path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();

    call.args.is_empty()
        && matches!(segments.as_slice(), [.., owner, function]
            if (owner == "ScrollHandle" && (function == "new" || function == "default"))
                || (owner == "Default" && function == "default"))
}

/// Where a handle is declared and first made.
struct Declarations<'a> {
    handle: &'a Handle,
    /// Private fields, or `let` bindings of a new handle.
    declared: usize,
    /// `name: ScrollHandle::new()` in a struct literal.
    made: usize,
    public: bool,
}

impl<'ast> Visit<'ast> for Declarations<'_> {
    fn visit_field(&mut self, field: &'ast syn::Field) {
        if let Handle::Field(name) = self.handle
            && field.ident.as_ref().is_some_and(|ident| ident == name)
            && last_segment(&field.ty).is_some_and(|ty| ty == "ScrollHandle")
        {
            self.declared += 1;
            self.public |= !matches!(field.vis, syn::Visibility::Inherited);
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let Handle::Local(name) = self.handle
            && let Pat::Ident(pattern) = &local.pat
            && pattern.ident == name
            && local
                .init
                .as_ref()
                .is_some_and(|init| is_new_handle(&init.expr))
        {
            self.declared += 1;
        }

        visit::visit_local(self, local);
    }

    fn visit_field_value(&mut self, value: &'ast syn::FieldValue) {
        if let Handle::Field(name) = self.handle
            && matches!(&value.member, syn::Member::Named(member) if member == name)
            && is_new_handle(&value.expr)
        {
            self.made += 1;
        }

        visit::visit_field_value(self, value);
    }
}

/// The scroll attributes of a file whose handle only keeps the position.
pub(super) fn scrolls(file: &File<'_>, invocations: &[Invocation]) -> Vec<Scroll> {
    let mut used = Vec::new();

    for view in invocations
        .iter()
        .filter_map(|invocation| invocation.view.as_ref())
    {
        elements(view.root(), &mut |element| {
            for attribute in &element.attributes {
                if is_scroll(&attribute.name)
                    && let AttributeValue::Expression(expression) = &attribute.value
                {
                    used.push((attribute.span, borrowed(expression)));
                }
            }
        });
    }

    let tokens = file.syntax.to_token_stream();

    used.iter()
        .filter_map(|(span, handle)| {
            let handle = handle.as_ref()?;

            let mut declarations = Declarations {
                handle,
                declared: 0,
                made: 0,
                public: false,
            };

            declarations.visit_file(&file.syntax);

            if declarations.declared == 0 || declarations.public {
                return None;
            }

            let borrows = used
                .iter()
                .filter(|(_, other)| other.as_ref() == Some(handle))
                .count();

            let (name, written) = match handle {
                Handle::Field(name) => (name, format!("self.{name}")),
                Handle::Local(name) => (name, name.clone()),
            };

            // The attribute's own name is a mention of a handle called `scroll`.
            let keys = if name == "scroll" { used.len() } else { 0 };
            let known = declarations.declared + declarations.made + borrows + keys;

            (mentions(tokens.clone(), name) == known).then_some(Scroll {
                span: *span,
                handle: written,
            })
        })
        .collect()
}
