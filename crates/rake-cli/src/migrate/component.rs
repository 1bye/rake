//! `#[rake::component]` functions: where each stands and its mechanical
//! rewrites.

use std::collections::BTreeSet;

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, FnArg, ItemFn, Pat, ReturnType, Stmt, Type};

use super::source::{Analysis, Edit, File, Finding, Imports, Invocation, Kind};

pub(super) struct Component<'a> {
    function: &'a ItemFn,
    attribute: &'a syn::Attribute,
}

pub(super) fn collect(file: &syn::File) -> Vec<Component<'_>> {
    struct Components<'a>(Vec<Component<'a>>);

    impl<'ast> Visit<'ast> for Components<'ast> {
        fn visit_item_fn(&mut self, function: &'ast ItemFn) {
            let attribute = function.attrs.iter().find(|attribute| {
                attribute
                    .path()
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "component")
            });

            if let Some(attribute) = attribute {
                self.0.push(Component {
                    function,
                    attribute,
                });
            }

            visit::visit_item_fn(self, function);
        }
    }

    let mut components = Components(Vec::new());

    components.visit_file(file);

    components.0
}

impl<'a> Component<'a> {
    pub fn name(&self) -> String {
        self.function.sig.ident.to_string()
    }

    pub fn contains(&self, byte: usize) -> bool {
        self.function.block.span().byte_range().contains(&byte)
    }

    pub fn views<'b>(&self, invocations: &'b [Invocation]) -> impl Iterator<Item = &'b Invocation> {
        invocations
            .iter()
            .filter(|invocation| self.contains(invocation.open))
    }

    /// The type parameter bounded by a trait named `Backend`.
    fn backend(&self) -> Option<(&'a syn::Ident, &'a syn::Path)> {
        self.function.sig.generics.type_params().find_map(|param| {
            param.bounds.iter().find_map(|bound| match bound {
                syn::TypeParamBound::Trait(bound)
                    if bound
                        .path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "Backend") =>
                {
                    Some((&param.ident, &bound.path))
                }
                _ => None,
            })
        })
    }

    /// Whether the author has made it backend-generic, completely or not. A
    /// `Backend` trait of the application's own does not count.
    pub fn is_generic(&self, imports: &Imports) -> bool {
        let Some((param, bound)) = self.backend() else {
            return false;
        };

        let written = bound
            .segments
            .iter()
            .any(|segment| segment.ident == "portable")
            || imports.from("Backend", "portable");

        written || returns_view(&self.function.sig.output, param)
    }

    fn arguments(&self) -> impl Iterator<Item = (&'a syn::PatType, String)> {
        self.function.sig.inputs.iter().filter_map(|argument| {
            let FnArg::Typed(argument) = argument else {
                return None;
            };

            let Pat::Ident(pattern) = &*argument.pat else {
                return None;
            };

            Some((argument, pattern.ident.to_string()))
        })
    }

    fn setup(&self) -> Option<(&'a syn::PatType, String)> {
        self.arguments()
            .find(|(argument, _)| setup_path(&argument.ty).is_some())
    }
}

/// The path of a `&mut …Setup` parameter.
fn setup_path(ty: &Type) -> Option<&syn::Path> {
    let Type::Reference(reference) = ty else {
        return None;
    };

    let Type::Path(path) = &*reference.elem else {
        return None;
    };

    path.path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "Setup")
        .then_some(&path.path)
}

fn returns_view(output: &ReturnType, param: &syn::Ident) -> bool {
    matches!(output, ReturnType::Type(_, ty)
        if matches!(&**ty, Type::Path(path)
            if path.path.segments.len() == 2
                && path.path.segments[0].ident == *param
                && path.path.segments[1].ident == "View"))
}

fn returns_element(output: &ReturnType) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };

    match &**ty {
        Type::ImplTrait(bounds) => bounds.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound)
                if bound.path.segments.last().is_some_and(|segment| segment.ident == "IntoElement"))
        }),
        Type::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "AnyElement"),
        _ => false,
    }
}

/// The one type argument of `Vec<…>`, as its last segment or `B::View`.
fn vec_of(ty: &Type) -> Option<&syn::Path> {
    let Type::Path(path) = ty else {
        return None;
    };

    let segment = path.path.segments.last()?;

    if segment.ident != "Vec" {
        return None;
    }

    let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return None;
    };

    match arguments.args.first()? {
        syn::GenericArgument::Type(Type::Path(inner)) => Some(&inner.path),
        _ => None,
    }
}

/// Markup the component can take from a caller, written the GPUI way.
fn is_element_children(ty: &Type, param: Option<&syn::Ident>, imports: &Imports) -> bool {
    // The GPUI function component's re-runnable children.
    if let Type::Path(path) = ty
        && let Some(last) = path.path.segments.last()
        && last.ident == "Children"
        && last.arguments.is_empty()
    {
        return path
            .path
            .segments
            .iter()
            .any(|segment| segment.ident == "reactive")
            || (path.path.segments.len() == 1 && imports.from("Children", "reactive"));
    }

    vec_of(ty).is_some_and(|path| {
        path.segments
            .last()
            .is_some_and(|segment| segment.ident == "AnyElement")
            || param.is_some_and(|param| {
                path.segments.len() == 2
                    && path.segments[0].ident == *param
                    && path.segments[1].ident == "View"
            })
    })
}

pub(super) fn migrate(
    file: &File<'_>,
    component: &Component<'_>,
    invocations: &[Invocation],
    requested: bool,
    edits: &mut Vec<Edit>,
    analysis: &mut Analysis,
) {
    if component.is_generic(&file.imports) {
        analysis.counts.generic += 1;
        complete(file, component, invocations, edits, analysis);

        return;
    }

    let name = component.name();
    let span = component.function.sig.ident.span();
    let mut handlers = Vec::new();
    let blockers = blockers(file, component, invocations, &mut handlers);

    if !blockers.is_empty() {
        analysis.counts.blocked += 1;

        for blocker in blockers {
            let mut finding = Finding::new(
                blocker.span,
                Kind::Manual,
                format!("`{name}`: {}", blocker.reason),
            );

            finding.group = Some(blocker.group);
            analysis.findings.push(finding);
        }

        if requested {
            analysis.findings.push(Finding::new(
                span,
                Kind::Manual,
                format!("`{name}` was left unchanged"),
            ));
        }

        return;
    }

    analysis.counts.ready += 1;

    if requested {
        read_handles(component, invocations, edits, analysis);
        convert(file, component, invocations, handlers, edits, analysis);
    } else {
        analysis.findings.push(Finding::new(
            span,
            Kind::Component,
            format!("`{name}` can become backend-generic: --component {name}"),
        ));
    }
}

/// Finishes a component whose author already added `B: Backend`.
fn complete(
    file: &File<'_>,
    component: &Component<'_>,
    invocations: &[Invocation],
    edits: &mut Vec<Edit>,
    analysis: &mut Analysis,
) {
    let Some((param, bound)) = component.backend() else {
        return;
    };

    let facade = bound
        .segments
        .iter()
        .position(|segment| segment.ident == "portable")
        .filter(|at| *at > 0)
        .map_or_else(
            || file.imports.facade(),
            |at| {
                bound
                    .segments
                    .iter()
                    .take(at)
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::")
            },
        );

    let mut rewrite = |range: std::ops::Range<usize>, span, text: String, message: String| {
        edits.push(Edit { range, text });
        analysis
            .findings
            .push(Finding::new(span, Kind::Rewrite, message));
    };

    if let Some((argument, _)) = component.setup()
        && let Some(path) = setup_path(&argument.ty)
        && let Some(last) = path.segments.last()
        && last.arguments.is_empty()
    {
        let portable = path
            .segments
            .iter()
            .any(|segment| segment.ident == "portable")
            || (path.segments.len() == 1 && file.imports.from("Setup", "portable"));

        let range = path.span().byte_range();

        let written = if portable {
            format!("{}<{param}>", &file.text[range.clone()])
        } else {
            format!("{facade}::portable::Setup<{param}>")
        };

        rewrite(
            range,
            path.span(),
            written.clone(),
            format!("the setup parameter is `&mut {written}`"),
        );
    }

    for (argument, name) in component.arguments() {
        if name == "children" && is_element_children(&argument.ty, Some(param), &file.imports) {
            let text = format!("{facade}::portable::Children<{param}>");

            rewrite(
                argument.ty.span().byte_range(),
                argument.ty.span(),
                text.clone(),
                format!("`children` is `{text}`"),
            );
        }
    }

    if returns_element(&component.function.sig.output)
        && let ReturnType::Type(_, ty) = &component.function.sig.output
    {
        let text = format!("{param}::View");

        rewrite(
            ty.span().byte_range(),
            ty.span(),
            text.clone(),
            format!("the component returns `{text}`"),
        );
    }

    for invocation in component.views(invocations) {
        remove_selector(invocation, edits, analysis);
    }
}

/// A portable component's own parameter selects the backend.
fn remove_selector(invocation: &Invocation, edits: &mut Vec<Edit>, analysis: &mut Analysis) {
    let Some(view) = &invocation.view else {
        return;
    };

    if !view.has_explicit_gpui_backend() && !view.has_explicit_zgx_backend() {
        return;
    }

    let tokens: Vec<_> = invocation.tokens.clone().into_iter().collect();

    // `gpui cx =>` keeps the context; a bare `zgx =>` goes whole.
    let end = match tokens.get(1) {
        Some(TokenTree::Ident(_)) => tokens.get(1),
        _ => tokens.get(3),
    };

    let (Some(first), Some(end)) = (tokens.first(), end) else {
        return;
    };

    edits.push(Edit {
        range: first.span().byte_range().start..end.span().byte_range().start,
        text: String::new(),
    });
    analysis.findings.push(Finding::new(
        first.span(),
        Kind::Rewrite,
        "a backend-generic component selects its own backend; the view! selector goes",
    ));
}

struct Blocker {
    span: Span,
    group: &'static str,
    reason: String,
}

/// Everything that keeps a concrete component from becoming generic. The
/// markup's own constructs are reported by the view audit.
fn blockers<'a>(
    file: &File<'_>,
    component: &Component<'a>,
    invocations: &[Invocation],
    handlers: &mut Vec<syn::ExprClosure>,
) -> Vec<Blocker> {
    let function = component.function;
    let signature = &function.sig;
    let name_span = signature.ident.span();
    let mut blockers: Vec<Blocker> = Vec::new();

    let mut block = |span, group: &'static str, reason: String| {
        blockers.push(Blocker {
            span,
            group,
            reason: if reason.is_empty() {
                group.into()
            } else {
                reason
            },
        });
    };

    if !matches!(component.attribute.meta, syn::Meta::Path(_)) {
        block(
            component.attribute.span(),
            "component: portable components have no `view` or `cached` options",
            String::new(),
        );
    }

    if !signature.generics.params.is_empty() || signature.generics.where_clause.is_some() {
        block(
            signature.generics.span(),
            "component: a portable component has one generic parameter, its backend",
            String::new(),
        );
    }

    let setup = component.setup();

    if let Some((argument, name)) = &setup {
        let path = setup_path(&argument.ty).expect("found as a setup");

        let reactive = path
            .segments
            .iter()
            .any(|segment| segment.ident == "reactive")
            || (path.segments.len() == 1 && file.imports.from("Setup", "reactive"));

        if !reactive {
            block(
                argument.ty.span(),
                "component: only a `reactive::Setup` has a portable counterpart",
                String::new(),
            );
        }

        if name != "cx" {
            block(
                argument.span(),
                "component: name the setup parameter `cx`",
                String::new(),
            );
        }

        if !matches!(signature.inputs.last(), Some(FnArg::Typed(last)) if std::ptr::eq(last, *argument))
        {
            block(
                argument.span(),
                "component: Setup must be the final parameter",
                String::new(),
            );
        }
    }

    let tail = match function.block.stmts.last() {
        Some(Stmt::Expr(Expr::Macro(tail), None)) => Some(&tail.mac),
        Some(Stmt::Macro(tail)) if tail.semi_token.is_none() => Some(&tail.mac),
        _ => None,
    };

    if !tail.is_some_and(|mac| {
        mac.path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "view")
    }) {
        block(
            name_span,
            "component: the body must end in one view!",
            String::new(),
        );
    }

    let statements = function.block.stmts.len().saturating_sub(1);

    for statement in &function.block.stmts[..statements] {
        if setup.is_none() || !is_signal_or_memo(statement) {
            block(
                statement.span(),
                "component: a statement other than `cx.signal(…)` or `cx.memo(…)`",
                "only `let x = cx.signal(…)` and `cx.memo(…)` keep their meaning in a portable setup, which runs once".into(),
            );
        }
    }

    let views: Vec<_> = component
        .views(invocations)
        .filter_map(|invocation| invocation.view.as_ref())
        .collect();

    if views.len() != 1 {
        block(
            name_span,
            "component: the body must hold exactly one view!",
            String::new(),
        );
    }

    for view in &views {
        if view.has_explicit_zgx_backend() || view.has_explicit_portable_backend() {
            block(
                name_span,
                "component: the view! already selects a backend",
                String::new(),
            );
        }
    }

    // Three-argument closures whose window arguments are unused get rewritten.
    // They live in the view!, which only its own parser reads.
    let tokens = function
        .block
        .stmts
        .last()
        .map(|statement| match statement {
            Stmt::Expr(Expr::Macro(tail), None) => tail.mac.tokens.clone(),
            Stmt::Macro(tail) => tail.mac.tokens.clone(),
            _ => TokenStream::new(),
        })
        .unwrap_or_default();

    let mut rewritable = 0;

    for view in &views {
        handler_closures(view.root(), &mut |closure| {
            if only_writes_signals(closure) {
                rewritable += 1;
                handlers.push(closure.clone());
            }
        });
    }

    for view in &views {
        let constructs = view
            .portability_issues()
            .into_iter()
            .filter(|issue| {
                !(issue.message.starts_with("three-argument")
                    && rewritable == three_argument_handlers(view))
            })
            .count();

        if constructs > 0 {
            block(
                name_span,
                "component: its markup is not portable",
                format!("its markup has {constructs} construct(s) listed separately"),
            );
        }
    }

    let handles = handles(component);

    for view in &views {
        attribute_reads(view.root(), &mut |name, expression| {
            if let Some(handle) = bare_name(expression)
                && handles.contains(&handle)
            {
                block(
                    expression.span(),
                    "component: a signal or memo used as an attribute value",
                    format!("`{name}={{{handle}}}` needs the value, as `{{{handle}.get(cx)}}`"),
                );
            }
        });
    }

    for (argument, name) in component.arguments() {
        if setup_path(&argument.ty).is_some() {
            continue;
        }

        if argument.attrs.iter().any(|attribute| {
            !attribute.path().is_ident("doc")
                && !(attribute.path().is_ident("prop")
                    && attribute
                        .parse_args::<syn::Ident>()
                        .is_ok_and(|option| option == "track"))
        }) {
            block(
                argument.span(),
                "component: a property option portable properties lack",
                format!("`{name}` has an option portable properties lack"),
            );
        }

        if name == "children" && is_element_children(&argument.ty, None, &file.imports) {
            let spliced: usize = views.iter().map(|view| spliced_children(view.root())).sum();

            if spliced != mentions(tokens.clone(), "children") {
                block(
                    argument.span(),
                    "component: `children` used other than as `{children}` in a container",
                    String::new(),
                );
            }

            continue;
        }

        if name == "cx" && setup.is_none() {
            block(
                argument.span(),
                "component: `cx` is the portable setup's name",
                String::new(),
            );
        }

        match neutral(&argument.ty) {
            None => block(
                argument.ty.span(),
                "component: a property type that may be GPUI-only",
                format!(
                    "`{name}: {}` may be a GPUI type; portable properties here are primitives, strings and Vec or Option of them",
                    &file.text[argument.ty.span().byte_range()],
                ),
            ),
            Some(Value::Owned) => {
                let uses = mentions(tokens.clone(), &name);

                if uses > 1 || (uses == 1 && views.iter().any(|view| has_control_flow(view.root())))
                {
                    block(
                        argument.span(),
                        "component: an owned property that portable markup would move twice",
                        format!(
                            "portable markup moves `{name}` into one closure; it is read {uses} time(s) here, so read it through a memo"
                        ),
                    );
                }
            }
            Some(Value::Copy) => {}
        }
    }

    let body = &file.text[function.block.span().byte_range()];

    for word in ["gpui", "window", "listener"] {
        if mentions(function.block.to_token_stream(), word) > 0 {
            block(
                name_span,
                "component: its body uses GPUI",
                format!("its body uses `{word}`"),
            );
        }
    }

    if body.contains("cfg(") {
        block(
            name_span,
            "component: its body has conditional compilation",
            String::new(),
        );
    }

    blockers
}

/// How often `name` is read in `tokens`, including `{name}` in format strings.
pub(super) fn mentions(tokens: TokenStream, name: &str) -> usize {
    tokens
        .into_iter()
        .map(|token| match token {
            TokenTree::Ident(ident) => usize::from(ident == name),
            TokenTree::Group(group) => mentions(group.stream(), name),
            TokenTree::Literal(literal) => {
                let literal = literal.to_string();

                literal.matches(&format!("{{{name}}}")).count()
                    + literal.matches(&format!("{{{name}:")).count()
            }
            TokenTree::Punct(_) => 0,
        })
        .sum()
}

enum Value {
    Copy,
    Owned,
}

/// Property types every backend can hold.
fn neutral(ty: &Type) -> Option<Value> {
    if let Type::Reference(reference) = ty {
        let text = matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("str"));

        return (text && reference.mutability.is_none()).then_some(Value::Copy);
    }

    let Type::Path(path) = ty else {
        return None;
    };

    let segment = path.path.segments.last()?;
    let name = segment.ident.to_string();

    match name.as_str() {
        "bool" | "char" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16"
        | "i32" | "i64" | "i128" | "isize" | "f32" | "f64" => Some(Value::Copy),
        "String" => Some(Value::Owned),
        "Vec" | "Option" => match &segment.arguments {
            syn::PathArguments::AngleBracketed(arguments) => match arguments.args.first()? {
                syn::GenericArgument::Type(inner) => neutral(inner).map(|_| Value::Owned),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn is_signal_or_memo(statement: &Stmt) -> bool {
    let Stmt::Local(local) = statement else {
        return false;
    };

    let Some(init) = &local.init else {
        return false;
    };

    init.diverge.is_none()
        && matches!(&*init.expr, Expr::MethodCall(call)
            if (call.method == "signal" || call.method == "memo")
                && matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident("cx")))
}

fn handler_closures(
    element: &rake_view_syntax::Element,
    visit: &mut impl FnMut(&syn::ExprClosure),
) {
    use rake_view_syntax::AttributeValue;

    elements(element, &mut |element| {
        for attribute in &element.attributes {
            if let AttributeValue::Expression(expression) = &attribute.value
                && attribute.name.starts_with("on:")
                && let Expr::Closure(closure) = &**expression
                && closure.inputs.len() == 3
            {
                visit(closure);
            }
        }
    });
}

fn three_argument_handlers(view: &rake_view_syntax::View) -> usize {
    let mut count = 0;

    handler_closures(view.root(), &mut |_| count += 1);

    count
}

/// `|_, _, cx|` whose `cx` is only the first argument of signal methods, so it
/// means the same as `|cx|` with a neutral context.
fn only_writes_signals(closure: &syn::ExprClosure) -> bool {
    let mut inputs = closure.inputs.iter();
    let ignored = |pattern: Option<&Pat>| matches!(pattern, Some(Pat::Wild(_)));

    if !ignored(inputs.next()) || !ignored(inputs.next()) {
        return false;
    }

    let Some(Pat::Ident(context)) = inputs.next() else {
        return false;
    };

    struct Signals<'a> {
        context: &'a syn::Ident,
        allowed: usize,
    }

    impl<'ast> Visit<'ast> for Signals<'_> {
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            if ["get", "set", "update", "set_if_changed"]
                .iter()
                .any(|method| call.method == method)
                && matches!(call.args.first(), Some(Expr::Path(path)) if path.path.is_ident(self.context))
            {
                self.allowed += 1;
            }

            visit::visit_expr_method_call(self, call);
        }
    }

    let mut signals = Signals {
        context: &context.ident,
        allowed: 0,
    };

    signals.visit_expr(&closure.body);

    let mentioned = mentions(closure.body.to_token_stream(), &context.ident.to_string());

    mentioned == signals.allowed
}

fn has_control_flow(element: &rake_view_syntax::Element) -> bool {
    use rake_view_syntax::Node;

    element.children.iter().any(|node| match node {
        Node::Element(element) => has_control_flow(element),
        Node::If { .. } | Node::Match { .. } | Node::For { .. } => true,
        Node::Text(_) | Node::Expression(_) => false,
    })
}

/// The names that hold a signal or a memo in the component's body.
fn handles(component: &Component<'_>) -> BTreeSet<String> {
    let mut handles = BTreeSet::new();

    for statement in &component.function.block.stmts {
        if is_signal_or_memo(statement)
            && let Stmt::Local(local) = statement
            && let Pat::Ident(pattern) = &local.pat
        {
            handles.insert(pattern.ident.to_string());
        }
    }

    // A tracked property is a memo of its value.
    for (argument, name) in component.arguments() {
        if argument
            .attrs
            .iter()
            .any(|attribute| attribute.path().is_ident("prop"))
        {
            handles.insert(name);
        }
    }

    handles
}

fn bare_name(expression: &Expr) -> Option<String> {
    let Expr::Path(path) = expression else {
        return None;
    };

    path.path.get_ident().map(ToString::to_string)
}

/// Visits each element of a view, including those in attributes and control flow.
pub(super) fn elements<'a>(
    element: &'a rake_view_syntax::Element,
    visit: &mut impl FnMut(&'a rake_view_syntax::Element),
) {
    use rake_view_syntax::{AttributeValue, Node};

    fn nodes<'a>(children: &'a [Node], visit: &mut impl FnMut(&'a rake_view_syntax::Element)) {
        for node in children {
            match node {
                Node::Element(element) => elements(element, visit),
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    nodes(then_nodes, visit);
                    nodes(else_nodes, visit);
                }
                Node::Match { arms, .. } => {
                    for arm in arms {
                        nodes(&arm.children, visit);
                    }
                }
                Node::For { children, .. } => nodes(children, visit),
                Node::Text(_) | Node::Expression(_) => {}
            }
        }
    }

    visit(element);

    for attribute in &element.attributes {
        if let AttributeValue::Markup(markup) = &attribute.value {
            elements(markup, visit);
        }
    }

    nodes(&element.children, visit);
}

/// The expression attributes of intrinsic elements that take a value, not a
/// handle. A component tag may take a signal, and so does an input's `value`.
fn attribute_reads(element: &rake_view_syntax::Element, visit: &mut impl FnMut(&str, &Expr)) {
    use rake_view_syntax::{AttributeValue, ElementKind};

    elements(element, &mut |element| {
        if element.kind() == ElementKind::Component {
            return;
        }

        for attribute in &element.attributes {
            if let AttributeValue::Expression(expression) = &attribute.value
                && !(element.kind() == ElementKind::Input && attribute.name == "value")
            {
                visit(&attribute.name, expression);
            }
        }
    });
}

/// How often `{children}` sits directly in a container.
fn spliced_children(element: &rake_view_syntax::Element) -> usize {
    use rake_view_syntax::{ElementKind, Node};

    let mut count = 0;

    elements(element, &mut |element| {
        if matches!(element.kind(), ElementKind::Container(_)) {
            count += element
                .children
                .iter()
                .filter(|node| {
                    matches!(node, Node::Expression(expression)
                        if bare_name(expression).as_deref() == Some("children"))
                })
                .count();
        }
    });

    count
}

/// A GPUI view shows a signal or memo placed among its children; portable
/// text is the value read from it.
fn read_handles(
    component: &Component<'_>,
    invocations: &[Invocation],
    edits: &mut Vec<Edit>,
    analysis: &mut Analysis,
) {
    let handles = handles(component);

    for view in component
        .views(invocations)
        .filter_map(|invocation| invocation.view.as_ref())
    {
        child_expressions(view.root(), &mut |expression| {
            let Expr::Path(path) = expression else {
                return;
            };

            let Some(name) = path.path.get_ident() else {
                return;
            };

            if !handles.contains(&name.to_string()) {
                return;
            }

            let end = name.span().byte_range().end;

            edits.push(Edit {
                range: end..end,
                text: ".get(cx)".into(),
            });
            analysis.findings.push(Finding::new(
                name.span(),
                Kind::Rewrite,
                format!("`{{{name}}}` is read as `{{{name}.get(cx)}}`"),
            ));
        });
    }
}

fn child_expressions(element: &rake_view_syntax::Element, visit: &mut impl FnMut(&Expr)) {
    use rake_view_syntax::Node;

    fn nodes(children: &[Node], visit: &mut impl FnMut(&Expr)) {
        for node in children {
            match node {
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    nodes(then_nodes, visit);
                    nodes(else_nodes, visit);
                }
                Node::Match { arms, .. } => {
                    for arm in arms {
                        nodes(&arm.children, visit);
                    }
                }
                Node::For { children, .. } => nodes(children, visit),
                Node::Expression(expression) => visit(expression),
                // Elements are reached by `elements`.
                Node::Element(_) | Node::Text(_) => {}
            }
        }
    }

    elements(element, &mut |element| nodes(&element.children, visit));
}

/// Adds `B: Backend` to a component nothing keeps concrete.
fn convert(
    file: &File<'_>,
    component: &Component<'_>,
    invocations: &[Invocation],
    handlers: Vec<syn::ExprClosure>,
    edits: &mut Vec<Edit>,
    analysis: &mut Analysis,
) {
    let facade = file.imports.facade();
    let signature = &component.function.sig;
    let name = component.name();

    let mut rewrite = |range: std::ops::Range<usize>, span, text: String, message: String| {
        edits.push(Edit { range, text });
        analysis
            .findings
            .push(Finding::new(span, Kind::Rewrite, message));
    };

    let after_name = signature.ident.span().byte_range().end;

    rewrite(
        after_name..after_name,
        signature.ident.span(),
        format!("<B: {facade}::portable::Backend>"),
        format!("`{name}` takes `B: Backend`"),
    );

    let setup_type = format!("{facade}::portable::Setup<B>");

    match component.setup() {
        Some((argument, _)) => {
            let path = setup_path(&argument.ty).expect("found as a setup");

            rewrite(
                path.span().byte_range(),
                path.span(),
                setup_type,
                "the setup is the portable one".into(),
            );
        }
        None => {
            let close = signature.paren_token.span.close().byte_range().start;

            let separator = if signature.inputs.is_empty() || signature.inputs.trailing_punct() {
                ""
            } else {
                ", "
            };

            rewrite(
                close..close,
                signature.ident.span(),
                format!("{separator}cx: &mut {setup_type}"),
                "the component takes a portable setup".into(),
            );
        }
    }

    for (argument, prop) in component.arguments() {
        if prop == "children" && is_element_children(&argument.ty, None, &file.imports) {
            let text = format!("{facade}::portable::Children<B>");

            rewrite(
                argument.ty.span().byte_range(),
                argument.ty.span(),
                text.clone(),
                format!("`children` is `{text}`"),
            );
        }
    }

    if let ReturnType::Type(_, ty) = &signature.output {
        rewrite(
            ty.span().byte_range(),
            ty.span(),
            "B::View".into(),
            "the component returns `B::View`".into(),
        );
    }

    for closure in handlers {
        let range =
            closure.or1_token.span().byte_range().start..closure.or2_token.span().byte_range().end;

        let Some(Pat::Ident(context)) = closure.inputs.last() else {
            continue;
        };

        rewrite(
            range,
            closure.span(),
            format!("|{}|", context.ident),
            "a portable handler takes the neutral context".into(),
        );
    }

    for invocation in component.views(invocations) {
        remove_selector(invocation, edits, analysis);
    }

    remove_setup_import(file, edits, analysis);

    let lines = component.function.span().start().line..=component.function.span().end().line;

    analysis.findings.retain(|finding| {
        !(finding.kind == Kind::Manual
            && lines.contains(&finding.line)
            && finding.message.starts_with("three-argument"))
    });
    analysis.converted.push(name);
    analysis.findings.push(Finding::new(
        signature.ident.span(),
        Kind::Component,
        "converted; build it, then check styles: utilities outside the portable subset are skipped with a warning when it runs",
    ));
}

/// Drops `use …reactive::Setup;` once no parameter needs it.
fn remove_setup_import(file: &File<'_>, edits: &mut Vec<Edit>, analysis: &mut Analysis) {
    // Still named by another component, or anywhere else.
    let named_elsewhere = collect(&file.syntax)
        .iter()
        .filter_map(Component::setup)
        .count()
        > 1
        || file.text.matches("Setup").count() > 2;

    if named_elsewhere {
        return;
    }

    for item in &file.syntax.items {
        let syn::Item::Use(item) = item else {
            continue;
        };

        let mut tree = &item.tree;
        let mut reactive = false;

        while let syn::UseTree::Path(path) = tree {
            reactive |= path.ident == "reactive";
            tree = &path.tree;
        }

        if reactive && matches!(tree, syn::UseTree::Name(name) if name.ident == "Setup") {
            edits.push(Edit {
                range: item.span().byte_range(),
                text: String::new(),
            });
            analysis.findings.push(Finding::new(
                item.span(),
                Kind::Rewrite,
                "`reactive::Setup` is no longer used",
            ));
        }
    }
}
