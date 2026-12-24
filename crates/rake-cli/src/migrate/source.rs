//! One file: what it holds, what can be rewritten and what needs a person.

use std::collections::BTreeSet;
use std::ops::Range;

use proc_macro2::{Span, TokenStream, TokenTree};
use rake_view_syntax::View;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use super::component::{self, Component};
use super::host::{self, Scroll};

/// What a finding asks of the reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    /// Done by `--write`.
    Rewrite,
    /// A change only a person can decide.
    Manual,
    /// Compiles portably and loses something.
    Degrades,
    /// Where one component stands.
    Component,
}

#[derive(Clone, Debug)]
pub(super) struct Finding {
    pub line: usize,
    pub column: usize,
    pub kind: Kind,
    pub message: String,
    /// The line of the summary this counts toward, without names or types.
    pub group: Option<&'static str>,
}

impl Finding {
    pub fn new(span: Span, kind: Kind, message: impl Into<String>) -> Self {
        let start = span.start();

        Self {
            line: start.line.max(1),
            column: start.column + 1,
            kind,
            message: message.into(),
            group: None,
        }
    }

    pub fn file(message: impl Into<String>) -> Self {
        Self {
            line: 1,
            column: 1,
            kind: Kind::Manual,
            message: message.into(),
            group: None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Counts {
    pub views: usize,
    pub portable_views: usize,
    pub blocked_views: usize,
    pub degraded_views: usize,
    pub gpui_views: usize,
    pub zgx_views: usize,
    pub components: usize,
    pub generic: usize,
    pub ready: usize,
    pub blocked: usize,
}

impl Counts {
    pub fn add(&mut self, other: &Self) {
        self.views += other.views;
        self.portable_views += other.portable_views;
        self.blocked_views += other.blocked_views;
        self.degraded_views += other.degraded_views;
        self.gpui_views += other.gpui_views;
        self.zgx_views += other.zgx_views;
        self.components += other.components;
        self.generic += other.generic;
        self.ready += other.ready;
        self.blocked += other.blocked;
    }
}

/// Text replacing a byte range of the original file.
#[derive(Debug)]
pub(super) struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

/// A component tag in a concrete `view!`.
pub(super) struct Tag {
    pub name: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Default)]
pub(super) struct Analysis {
    pub findings: Vec<Finding>,
    pub counts: Counts,
    pub output: Option<String>,
    /// Components named on the command line that this file defines.
    pub requested: Vec<String>,
    pub converted: Vec<String>,
    pub concrete_tags: Vec<Tag>,
}

/// One `view!` invocation.
pub(super) struct Invocation {
    pub tokens: TokenStream,
    pub open: usize,
    pub view: Option<View>,
}

pub(super) struct File<'a> {
    pub text: &'a str,
    pub syntax: syn::File,
    pub imports: Imports,
}

/// The `use` leaves of a file, as written.
#[derive(Default)]
pub(super) struct Imports {
    paths: Vec<Vec<String>>,
}

impl Imports {
    fn collect(file: &syn::File) -> Self {
        struct Uses(Vec<Vec<String>>);

        impl Uses {
            fn tree(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
                let leaf = |name: String, prefix: &[String]| {
                    let mut path = prefix.to_vec();

                    path.push(name);

                    path
                };

                match tree {
                    syn::UseTree::Path(path) => {
                        prefix.push(path.ident.to_string());
                        self.tree(&path.tree, prefix);
                        prefix.pop();
                    }
                    syn::UseTree::Name(name) => {
                        self.0.push(leaf(name.ident.to_string(), prefix));
                    }
                    syn::UseTree::Rename(name) => {
                        self.0.push(leaf(name.ident.to_string(), prefix));
                    }
                    syn::UseTree::Glob(_) => self.0.push(leaf("*".into(), prefix)),
                    syn::UseTree::Group(group) => {
                        for tree in &group.items {
                            self.tree(tree, prefix);
                        }
                    }
                }
            }
        }

        impl<'ast> Visit<'ast> for Uses {
            fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
                self.tree(&item.tree, &mut Vec::new());
            }
        }

        let mut uses = Uses(Vec::new());

        uses.visit_file(file);

        Self { paths: uses.0 }
    }

    /// The paths that bring `name` into scope.
    fn of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [String]> {
        self.paths
            .iter()
            .filter(move |path| path.last().is_some_and(|leaf| leaf == name))
            .map(Vec::as_slice)
    }

    /// Whether `name` comes from a path through `module`.
    pub fn from(&self, name: &str, module: &str) -> bool {
        self.of(name)
            .any(|path| path.iter().any(|segment| segment == module))
    }

    fn glob_of(&self, module: &str) -> bool {
        self.of("*")
            .any(|path| path.iter().any(|segment| segment == module))
    }

    /// The crate portable items are reached through, `rake` unless the file
    /// says otherwise.
    pub fn facade(&self) -> String {
        self.paths
            .iter()
            .find_map(|path| {
                let at = path.iter().position(|segment| segment == "portable")?;

                (at > 0).then(|| path[..at].join("::"))
            })
            .unwrap_or_else(|| "rake".into())
    }
}

pub(super) fn analyze(text: &str, requested: &BTreeSet<String>) -> Analysis {
    let mut analysis = Analysis::default();

    let syntax = match syn::parse_file(text) {
        Ok(syntax) => syntax,
        Err(error) => {
            analysis.findings.push(Finding::new(
                error.span(),
                Kind::Manual,
                format!("the file does not parse: {error}"),
            ));

            return analysis;
        }
    };

    let file = File {
        text,
        imports: Imports::collect(&syntax),
        syntax,
    };

    let invocations = invocations(&file, &mut analysis);
    let components = component::collect(&file.syntax);
    let mut edits = Vec::new();

    audit_views(&file, &invocations, &components, &mut analysis);
    old_macros(&file, &components, &mut edits, &mut analysis);
    signal_entity(&file, &mut edits, &mut analysis);

    analysis.counts.components = components.len();

    for component in &components {
        if requested.contains(&component.name()) {
            analysis.requested.push(component.name());
        }

        component::migrate(
            &file,
            component,
            &invocations,
            requested.contains(&component.name()),
            &mut edits,
            &mut analysis,
        );
    }

    analysis.output = apply(text, edits, &mut analysis);

    // Conversion is checked on its result: whatever the portable lowering
    // would still refuse leaves the file as it was.
    if !analysis.converted.is_empty()
        && let Some(output) = &analysis.output
        && let Some(message) = refused(output, &analysis.converted)
    {
        analysis.output = None;
        analysis.converted.clear();
        analysis
            .findings
            .retain(|finding| finding.kind != Kind::Rewrite);
        analysis.findings.push(Finding::file(format!(
            "conversion left nothing changed here: {message}"
        )));
    }

    analysis
}

/// Why the converted components in `output` would not compile, if known.
fn refused(output: &str, converted: &[String]) -> Option<String> {
    let syntax = match syn::parse_file(output) {
        Ok(syntax) => syntax,
        Err(error) => return Some(error.to_string()),
    };

    let file = File {
        text: output,
        imports: Imports::collect(&syntax),
        syntax,
    };

    let mut analysis = Analysis::default();
    let invocations = invocations(&file, &mut analysis);

    component::collect(&file.syntax)
        .iter()
        .filter(|component| converted.contains(&component.name()))
        .flat_map(|component| component.views(&invocations))
        .filter_map(|invocation| invocation.view.as_ref())
        .flat_map(View::portability_issues)
        .find(|issue| !issue.degrades)
        .map(|issue| issue.message)
}

fn apply(text: &str, mut edits: Vec<Edit>, analysis: &mut Analysis) -> Option<String> {
    if edits.is_empty() {
        return None;
    }

    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));

    if edits
        .windows(2)
        .any(|pair| pair[0].range.end > pair[1].range.start)
    {
        analysis
            .findings
            .retain(|finding| finding.kind != Kind::Rewrite);
        analysis.converted.clear();
        analysis
            .findings
            .push(Finding::file("rewrites overlap here; none were applied"));

        return None;
    }

    let mut output = text.to_owned();

    for edit in edits.iter().rev() {
        output.replace_range(edit.range.clone(), &edit.text);
    }

    Some(output)
}

fn invocations(file: &File<'_>, analysis: &mut Analysis) -> Vec<Invocation> {
    let found = crate::view_source::invocations(file.text).unwrap_or_default();

    found
        .into_iter()
        .map(|invocation| {
            let view = match syn::parse2::<View>(invocation.tokens.clone()) {
                Ok(view) => Some(view),
                Err(error) => {
                    analysis.findings.push(Finding::new(
                        error.span(),
                        Kind::Manual,
                        format!("this view! does not parse: {error}"),
                    ));

                    None
                }
            };

            Invocation {
                open: invocation.open.byte_range().start,
                tokens: invocation.tokens,
                view,
            }
        })
        .collect()
}

fn audit_views(
    file: &File<'_>,
    invocations: &[Invocation],
    components: &[Component<'_>],
    analysis: &mut Analysis,
) {
    // Selectors inside a half-migrated component are rewritten, not audited.
    let generic: Vec<_> = components
        .iter()
        .filter(|component| component.is_generic(&file.imports))
        .collect();

    let generic_names = generic.iter().map(|component| component.name()).collect();
    let hosts = host::collect(&file.syntax);
    let mut planned = BTreeSet::new();
    let scrolls = host::scrolls(file, invocations);

    for invocation in invocations {
        let Some(view) = &invocation.view else {
            continue;
        };

        analysis.counts.views += 1;

        let in_generic = generic
            .iter()
            .any(|component| component.contains(invocation.open));

        if view.has_explicit_zgx_backend() && !in_generic {
            analysis.counts.zgx_views += 1;

            continue;
        }

        if view.has_explicit_gpui_backend() && !in_generic {
            analysis.counts.gpui_views += 1;

            continue;
        }

        if !view.has_explicit_portable_backend() && !in_generic {
            collect_tags(view.root(), &mut analysis.concrete_tags);
        }

        let issues = view.portability_issues();

        if issues.iter().any(|issue| !issue.degrades) {
            analysis.counts.blocked_views += 1;
        } else if issues.is_empty() {
            analysis.counts.portable_views += 1;
        } else {
            analysis.counts.degraded_views += 1;
        }

        // A `render` has no component to convert, so its view is planned as a
        // host instead.
        if let Some(index) = hosts.iter().position(|host| host.contains(invocation.open))
            && !view.has_explicit_portable_backend()
            && !in_generic
        {
            analysis.findings.extend(host::plan(
                file,
                &hosts[index],
                invocation,
                view,
                planned.insert(index),
                &generic_names,
                &scrolls,
            ));

            continue;
        }

        for issue in issues {
            let kind = if issue.degrades {
                Kind::Degrades
            } else {
                Kind::Manual
            };

            analysis
                .findings
                .push(match Scroll::at(&scrolls, issue.span) {
                    Some(scroll) => scroll.finding(),
                    None => Finding::new(issue.span, kind, issue.message),
                });
        }
    }
}

fn collect_tags(element: &rake_view_syntax::Element, tags: &mut Vec<Tag>) {
    use rake_view_syntax::{AttributeValue, ElementKind, Node};

    fn nodes(children: &[Node], tags: &mut Vec<Tag>) {
        for node in children {
            match node {
                Node::Element(element) => collect_tags(element, tags),
                Node::If {
                    then_nodes,
                    else_nodes,
                    ..
                } => {
                    nodes(then_nodes, tags);
                    nodes(else_nodes, tags);
                }
                Node::Match { arms, .. } => {
                    for arm in arms {
                        nodes(&arm.children, tags);
                    }
                }
                Node::For { children, .. } => nodes(children, tags),
                Node::Text(_) | Node::Expression(_) => {}
            }
        }
    }

    if element.kind() == ElementKind::Component
        && let Some(segment) = element.tag_path().segments.last()
    {
        let start = element.tag.span().start();

        tags.push(Tag {
            name: segment.ident.to_string(),
            line: start.line,
            column: start.column + 1,
        });
    }

    for attribute in &element.attributes {
        if let AttributeValue::Markup(markup) = &attribute.value {
            collect_tags(markup, tags);
        }
    }

    nodes(&element.children, tags);
}

/// `rake_zgx::view!` and `native_view!` no longer exist.
fn old_macros(
    file: &File<'_>,
    components: &[Component<'_>],
    edits: &mut Vec<Edit>,
    analysis: &mut Analysis,
) {
    struct Macros<'a>(Vec<&'a syn::Macro>);

    impl<'ast> Visit<'ast> for Macros<'ast> {
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            self.0.push(mac);
            visit::visit_macro(self, mac);
        }
    }

    let mut macros = Macros(Vec::new());

    macros.visit_file(&file.syntax);

    for mac in macros.0 {
        let segments: Vec<_> = mac
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();

        let path = mac.path.span().byte_range();

        match segments
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["rake_zgx", "view"] => {
                let open = match &mac.delimiter {
                    syn::MacroDelimiter::Paren(token) => token.span.open(),
                    syn::MacroDelimiter::Brace(token) => token.span.open(),
                    syn::MacroDelimiter::Bracket(token) => token.span.open(),
                };

                let inside = open.byte_range().end;

                let selected = matches!(
                    mac.tokens.clone().into_iter().next(),
                    Some(TokenTree::Ident(first)) if first == "zgx"
                );

                // A backend-generic component takes its backend from its
                // parameter.
                let generic = components.iter().any(|component| {
                    component.is_generic(&file.imports) && component.contains(inside)
                });

                edits.push(Edit {
                    range: path,
                    text: "rake::view".into(),
                });

                if !selected && !generic {
                    edits.push(Edit {
                        range: inside..inside,
                        text: " zgx =>".into(),
                    });
                }

                analysis.findings.push(Finding::new(
                    mac.path.span(),
                    Kind::Rewrite,
                    "`rake_zgx::view!` is `rake::view!(zgx => …)`",
                ));
            }
            [.., "native_view"] => {
                let last = mac.path.segments.last().expect("matched a segment");

                edits.push(Edit {
                    range: last.ident.span().byte_range(),
                    text: "view".into(),
                });
                analysis.findings.push(Finding::new(
                    mac.path.span(),
                    Kind::Rewrite,
                    "`native_view!` is `view!`",
                ));
            }
            _ => {}
        }
    }
}

/// `Signal::entity` is an extension trait method on GPUI signals.
fn signal_entity(file: &File<'_>, edits: &mut Vec<Edit>, analysis: &mut Analysis) {
    struct Uses<'a> {
        calls: Vec<&'a syn::ExprPath>,
        methods: Vec<&'a syn::ExprMethodCall>,
    }

    impl<'ast> Visit<'ast> for Uses<'ast> {
        fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
            let segments = &path.path.segments;
            let length = segments.len();

            if length >= 2
                && segments[length - 2].ident == "Signal"
                && segments[length - 1].ident == "entity"
            {
                self.calls.push(path);
            }
        }

        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            if call.method == "entity" && call.args.len() == 1 {
                self.methods.push(call);
            }

            visit::visit_expr_method_call(self, call);
        }
    }

    let imports = &file.imports;
    let in_scope = imports.from("SignalExt", "reactive") || imports.glob_of("reactive");

    if in_scope {
        return;
    }

    let mut uses = Uses {
        calls: Vec::new(),
        methods: Vec::new(),
    };

    uses.visit_file(&file.syntax);

    for call in uses.calls {
        let segments: Vec<_> = call
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();

        // The reactive signal, by its full path or by its import.
        let written = &segments[..segments.len() - 2];

        let module = if written.iter().any(|segment| segment == "reactive") {
            Some(written.join("::"))
        } else if written.is_empty() {
            imports
                .paths
                .iter()
                .find(|path| {
                    path.last().is_some_and(|leaf| leaf == "Signal")
                        && path.iter().any(|segment| segment == "reactive")
                })
                .map(|path| path[..path.len() - 1].join("::"))
        } else {
            None
        };

        let Some(module) = module else {
            continue;
        };

        edits.push(Edit {
            range: call.path.span().byte_range(),
            text: format!("{module}::SignalExt::entity"),
        });
        analysis.findings.push(Finding::new(
            call.path.span(),
            Kind::Rewrite,
            "`Signal::entity` is `reactive::SignalExt::entity`",
        ));
    }

    let reactive = imports
        .paths
        .iter()
        .any(|path| path.iter().any(|segment| segment == "reactive"));

    if reactive {
        for call in uses.methods {
            analysis.findings.push(Finding::new(
                call.method.span(),
                Kind::Manual,
                "`.entity(…)` on a signal needs `use rake::reactive::SignalExt`; portable code has no entity access",
            ));
        }
    }
}
