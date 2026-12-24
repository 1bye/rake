//! `rake migrate portable`: moves source toward backend-generic views.
//!
//! It rewrites only what follows from the source alone and prints everything
//! else for a person to decide. It parses, and never builds, the project.

mod component;
mod host;
mod source;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use source::{Analysis, Finding, Kind};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str =
    "Usage: rake migrate portable [PATH...] [--write] [--component NAME]... [--summary]

Without --write, prints what would change and writes nothing.

Rewrites:
  rake_zgx::view! and native_view! become rake::view!
  in a component that already has a `B: Backend` parameter: Setup<B>,
    Children<B>, a B::View return and no backend selector in its view!
  Signal::entity(..) goes through reactive::SignalExt
  --component NAME adds `B: Backend` to that component, when nothing in it
    needs a person. Repeat for more components.

Everything else is printed for review: `manual` is a change to make by hand,
`degrades` compiles portably and loses something.
A view! in `impl Render` is planned as a move to `view!(gpui setup => …)`;
nothing in it is rewritten.
--summary prints the counts without the individual findings.
Guide: docs/guides/portable-views.md";

struct Options {
    paths: Vec<PathBuf>,
    components: BTreeSet<String>,
    write: bool,
    summary: bool,
}

fn options(arguments: &[String]) -> Result<Option<Options>> {
    let mut arguments = arguments.iter();

    match arguments.next().map(String::as_str) {
        Some("portable") => {}
        Some("--help" | "-h") | None => {
            println!("{HELP}");

            return Ok(None);
        }
        Some(other) => {
            return Err(format!("unknown migration `{other}`; expected `portable`").into());
        }
    }

    let mut options = Options {
        paths: Vec::new(),
        components: BTreeSet::new(),
        write: false,
        summary: false,
    };

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--write" => options.write = true,
            "--summary" => options.summary = true,
            "--component" => {
                let name = arguments.next().ok_or("--component requires a name")?;

                options.components.insert(name.clone());
            }
            "--help" | "-h" => {
                println!("{HELP}");

                return Ok(None);
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown migrate option: {option}").into());
            }
            path => options.paths.push(PathBuf::from(path)),
        }
    }

    Ok(Some(options))
}

pub(crate) fn run(arguments: &[String]) -> Result<()> {
    let Some(options) = options(arguments)? else {
        return Ok(());
    };

    let cwd = std::env::current_dir()?;
    let mut sources = Vec::new();

    for (path, text) in read(&cwd, &options.paths)? {
        let name = path.strip_prefix(&cwd).unwrap_or(&path);

        sources.push((name.display().to_string(), path, text));
    }

    let mut report = Report::new(
        sources
            .iter()
            .map(|(name, _, text)| (name.as_str(), text.as_str())),
        &options.components,
    )?;

    if options.write {
        let mut outputs = Vec::new();

        for (name, path, original) in &sources {
            let Some(migrated) = report.outputs.get(name) else {
                continue;
            };

            outputs.push((path, original, crate::format::fixed_source(path, migrated)?));
        }

        // A formatting failure or a concurrent edit leaves every file alone.
        for (path, original, _) in &outputs {
            if fs::read_to_string(path)? != **original {
                return Err(format!("{}: source changed during migration", path.display()).into());
            }
        }

        for (path, _, output) in outputs {
            fs::write(path, output)?;
        }
    }

    report.written = options.write;
    print!("{}", report.render(options.summary));

    Ok(())
}

fn read(cwd: &Path, paths: &[PathBuf]) -> Result<Vec<(PathBuf, String)>> {
    let mut files = BTreeSet::new();

    let paths = if paths.is_empty() {
        vec![cwd.to_owned()]
    } else {
        paths.to_vec()
    };

    for path in paths {
        let path = path
            .canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))?;

        if path.is_dir() {
            files.extend(crate::lint::files(&path)?);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.insert(path);
        } else {
            return Err(format!("{}: expected a Rust file or a directory", path.display()).into());
        }
    }

    files
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path)?;

            Ok((path, text))
        })
        .collect()
}

struct Report {
    files: Vec<(String, Analysis)>,
    /// The new text of each file that changes.
    outputs: BTreeMap<String, String>,
    written: bool,
}

impl Report {
    fn new<'a>(
        sources: impl Iterator<Item = (&'a str, &'a str)>,
        components: &BTreeSet<String>,
    ) -> Result<Self> {
        let mut report = Self {
            files: Vec::new(),
            outputs: BTreeMap::new(),
            written: false,
        };

        let mut defined: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for (name, text) in sources {
            let analysis = source::analyze(text, components);

            for component in &analysis.requested {
                defined
                    .entry(component.clone())
                    .or_default()
                    .push(name.to_owned());
            }

            if let Some(output) = &analysis.output {
                report.outputs.insert(name.to_owned(), output.clone());
            }

            report.files.push((name.to_owned(), analysis));
        }

        for component in components {
            match defined.get(component).map(Vec::as_slice) {
                None => {
                    return Err(format!("no component named `{component}` in these paths").into());
                }
                Some([_]) => {}
                Some(files) => {
                    return Err(format!(
                        "`{component}` is defined in {}; pass the one file to convert",
                        files.join(", ")
                    )
                    .into());
                }
            }
        }

        report.name_callers();

        Ok(report)
    }

    /// A converted component no longer builds in a concrete `view!`.
    fn name_callers(&mut self) {
        let converted: BTreeSet<String> = self
            .files
            .iter()
            .flat_map(|(_, analysis)| analysis.converted.iter().cloned())
            .collect();

        for (_, analysis) in &mut self.files {
            for tag in &analysis.concrete_tags {
                if converted.contains(&tag.name) {
                    analysis.findings.push(Finding {
                        line: tag.line,
                        column: tag.column,
                        kind: Kind::Manual,
                        message: format!(
                            "`<{}>` is used in a concrete view! here; move that view to `view!(gpui setup => …)`",
                            tag.name
                        ),
                        group: Some("a converted component is used in a concrete view!"),
                    });
                }
            }

            analysis
                .findings
                .sort_by_key(|finding| (finding.line, finding.column));
        }
    }

    fn render(&self, summary: bool) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        let mut totals = source::Counts::default();
        let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
        let mut constructs: BTreeMap<String, usize> = BTreeMap::new();

        for (name, analysis) in &self.files {
            totals.add(&analysis.counts);

            for finding in &analysis.findings {
                *kinds.entry(finding.kind).or_default() += 1;

                if matches!(finding.kind, Kind::Manual | Kind::Degrades) {
                    let head = finding
                        .group
                        .unwrap_or_else(|| finding.message.split(';').next().unwrap_or_default());

                    *constructs.entry(head.to_owned()).or_default() += 1;
                }

                if summary {
                    continue;
                }

                let label = match finding.kind {
                    Kind::Rewrite if self.written => "rewrote",
                    Kind::Rewrite => "would rewrite",
                    Kind::Manual => "manual",
                    Kind::Degrades => "degrades",
                    Kind::Component => "component",
                };

                let _ = writeln!(
                    out,
                    "{name}:{}:{}: {label}: {}",
                    finding.line, finding.column, finding.message
                );
            }
        }

        let count = |kind| kinds.get(&kind).copied().unwrap_or_default();

        let _ = writeln!(out, "rake migrate portable: {} file(s)", self.files.len());

        let _ = writeln!(
            out,
            "  view!: {} ({} portable as written, {} GPUI-only, {} degrade, {} view!(gpui), {} view!(zgx))",
            totals.views,
            totals.portable_views,
            totals.blocked_views,
            totals.degraded_views,
            totals.gpui_views,
            totals.zgx_views,
        );

        let _ = writeln!(
            out,
            "  components: {} ({} backend-generic, {} ready to convert, {} need work)",
            totals.components, totals.generic, totals.ready, totals.blocked,
        );

        let _ = writeln!(
            out,
            "  rewrites: {} in {} file(s){}",
            count(Kind::Rewrite),
            self.outputs.len(),
            if self.written {
                ""
            } else {
                " (dry run; --write applies them)"
            },
        );

        let _ = writeln!(
            out,
            "  review: {} manual, {} degrades",
            count(Kind::Manual),
            count(Kind::Degrades),
        );

        let mut constructs: Vec<_> = constructs.into_iter().collect();

        constructs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        for (construct, number) in constructs {
            let _ = writeln!(out, "  {number:>5}  {construct}");
        }

        out
    }
}
