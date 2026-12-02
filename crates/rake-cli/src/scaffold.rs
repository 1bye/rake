//! Offline project creation from embedded, native/browser templates.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "rake new NAME [--rake-path PATH | --rake-rev REV] [--motion] [--git] [--json]
Creates a routed desktop/browser app in NAME, an absent or empty directory.
PATH is the local crates/rake directory. REV must be a full Git commit hash.
Without either option, use the tested SDK release or the CLI checkout revision.
--motion enables rake::motion and patches gpui-pre from the same Rake source.";

const RAKE_GIT: &str = "https://github.com/1bye/rake";

const FILES: &[(&str, &str)] = &[
    ("AGENTS.md", include_str!("../templates/default/AGENTS.md")),
    ("CLAUDE.md", include_str!("../templates/default/CLAUDE.md")),
    (
        "Cargo.toml",
        include_str!("../templates/default/Cargo.toml.template"),
    ),
    (
        "rust-toolchain.toml",
        include_str!("../templates/default/rust-toolchain.toml"),
    ),
    (
        "src/lib.rs",
        include_str!("../templates/default/src/lib.rs"),
    ),
    (
        "src/main.rs",
        include_str!("../templates/default/src/main.rs"),
    ),
    (
        "web/index.html",
        include_str!("../templates/default/web/index.html"),
    ),
    (".gitignore", include_str!("../templates/default/gitignore")),
    ("README.md", include_str!("../templates/default/README.md")),
];

/// Where the scaffold takes Rake from. The motion patch must come from the same source.
enum Source {
    Path(PathBuf),
    Git(String),
    Registry(String),
}

impl Source {
    fn dependency(&self, motion: bool) -> Result<String> {
        let source = match self {
            Self::Path(path) => format!("path = {}", serde_json::to_string(path)?),
            Self::Git(revision) => format!("git = \"{RAKE_GIT}\", rev = \"{revision}\""),
            Self::Registry(version) => format!("version = \"{version}\""),
        };
        let features = if motion {
            ", features = [\"motion\"]"
        } else {
            ""
        };

        Ok(format!("{{ package = \"rake-app\", {source}{features} }}"))
    }

    /// The `[patch.crates-io]` section that swaps in Rake's patched gpui-pre.
    fn motion_patch(&self) -> Result<String> {
        let source = match self {
            Self::Path(path) => {
                let vendored = path.join("../../vendor/gpui-pre").canonicalize().map_err(
                    |_| "--motion with --rake-path needs vendor/gpui-pre in the same Rake checkout",
                )?;

                format!("path = {}", serde_json::to_string(&vendored)?)
            }
            Self::Git(revision) => format!("git = \"{RAKE_GIT}\", rev = \"{revision}\""),
            Self::Registry(version) => format!(
                "git = \"{RAKE_GIT}\", tag = \"v{}\"",
                version.trim_start_matches('=')
            ),
        };

        Ok(format!(
            "\n# rake::motion needs Rake's patched gpui-pre. Cargo reads patches only from the\n\
             # workspace root, so move this there if the app joins a workspace.\n\
             [patch.crates-io]\n\
             gpui-pre = {{ {source} }}\n"
        ))
    }
}

fn registry_version() -> Result<String> {
    let manifest: toml::Value = toml::from_str(include_str!("../Cargo.toml"))?;

    manifest
        .get("dev-dependencies")
        .and_then(|dependencies| dependencies.get("rake"))
        .and_then(|sdk| sdk.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "CLI manifest is missing its tested SDK version".into())
}

fn validate_name(name: &str) -> Result<()> {
    const RESERVED: &[&str] = &[
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "extern",
        "false",
        "fn",
        "for",
        "gen",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "true",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
        "abstract",
        "become",
        "box",
        "do",
        "final",
        "macro",
        "override",
        "priv",
        "try",
        "typeof",
        "unsized",
        "virtual",
        "yield",
        "rake",
        "std",
        "core",
        "alloc",
        "proc-macro",
        "proc_macro",
        "test",
        "build",
        "deps",
        "examples",
        "incremental",
    ];
    let valid_start = name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    let windows_name = name.to_ascii_uppercase();

    let windows_reserved = ["CON", "PRN", "AUX", "NUL"].contains(&windows_name.as_str())
        || (1..=9).any(|number| {
            windows_name == format!("COM{number}") || windows_name == format!("LPT{number}")
        });

    if !valid_start
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || RESERVED.contains(&name)
        || windows_reserved
    {
        return Err("NAME must be a portable Cargo package name: start with an ASCII letter, use only letters, digits, hyphens or underscores (at most 64 characters), and avoid reserved names".into());
    }

    Ok(())
}

fn validate_revision(revision: &str) -> Result<()> {
    if revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("--rake-rev must be a full 40-character Git commit hash".into());
    }

    Ok(())
}

fn value(arguments: &mut std::slice::Iter<'_, String>, option: &str) -> Result<String> {
    arguments
        .next()
        .filter(|value| !value.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("{option} requires a value").into())
}

// Only created files and empty created directories are removed on a failed write.
struct Created {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    complete: bool,
}

impl Drop for Created {
    fn drop(&mut self) {
        if !self.complete {
            for file in self.files.iter().rev() {
                let _ = fs::remove_file(file);
            }

            for directory in self.directories.iter().rev() {
                let _ = fs::remove_dir(directory);
            }
        }
    }
}

fn install(directory: &Path, files: &[(&str, String)], git: Option<&Path>) -> Result<()> {
    let mut created = Created {
        files: Vec::new(),
        directories: Vec::new(),
        complete: false,
    };

    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if !metadata.is_dir() || fs::read_dir(directory)?.next().transpose()?.is_some() {
                return Err(format!(
                    "refusing to write into existing non-empty directory or non-directory: {}",
                    directory.display()
                )
                .into());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(directory)?;
            created.directories.push(directory.to_owned());
        }
        Err(error) => return Err(error.into()),
    }

    for name in [
        "src",
        "web",
        ".agents",
        ".agents/skills",
        ".agents/skills/rake-gpui",
    ] {
        let path = directory.join(name);

        fs::create_dir(&path)?;
        created.directories.push(path);
    }

    for (name, content) in files {
        let path = directory.join(name);

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;

        created.files.push(path);
        file.write_all(content.as_bytes())?;
    }

    if let Some(git) = git {
        let destination = directory.join(".git");

        if destination.symlink_metadata().is_ok() {
            return Err("refusing to replace an existing .git".into());
        }

        // Git runs in a private staging directory; a failed init touches no user files.
        fs::rename(git, destination)?;
    }

    created.complete = true;

    Ok(())
}

pub(crate) fn run(arguments: &[String]) -> Result<()> {
    if arguments
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!("{HELP}");

        return Ok(());
    }

    let mut name = None;
    let mut rake_path = None;
    let mut revision = None;
    let mut git = false;
    let mut json = false;
    let mut motion = false;
    let mut arguments = arguments.iter();

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--rake-path" if rake_path.is_none() => {
                rake_path = Some(value(&mut arguments, argument)?)
            }
            "--rake-rev" if revision.is_none() => revision = Some(value(&mut arguments, argument)?),
            "--git" if !git => git = true,
            "--motion" if !motion => motion = true,
            "--json" if !json => json = true,
            argument if !argument.starts_with('-') && name.is_none() => name = Some(argument),
            _ => return Err(format!("unexpected new argument: {argument}\n{HELP}").into()),
        }
    }

    let name = name.ok_or(HELP)?;

    validate_name(name)?;

    if rake_path.is_some() && revision.is_some() {
        return Err("--rake-path and --rake-rev cannot be combined".into());
    }

    let source = if let Some(path) = rake_path {
        let path = Path::new(&path).canonicalize()?;

        if !path.join("Cargo.toml").is_file() {
            return Err("--rake-path must contain Rake's Cargo.toml (usually crates/rake)".into());
        }

        Source::Path(path)
    } else if let Some(revision) = revision
        .as_deref()
        .or(option_env!("RAKE_BUILD_REV").filter(|revision| !revision.is_empty()))
    {
        validate_revision(revision)?;

        Source::Git(revision.to_owned())
    } else {
        Source::Registry(registry_version()?)
    };

    let dependency = source.dependency(motion)?;
    let patch = if motion {
        source.motion_patch()?
    } else {
        String::new()
    };

    let crate_name = name.replace('-', "_");

    let application_id = format!(
        "com.example.{}",
        name.replace('_', "-").to_ascii_lowercase()
    );

    let parent = std::env::current_dir()?;
    let directory = parent.join(name);

    let placeholders =
        regex::Regex::new(r"\{\{(name|crate_name|application_id|dependency|patch)\}\}")?;

    let mut files: Vec<_> = FILES
        .iter()
        .map(|(path, content)| {
            let content = placeholders.replace_all(content, |capture: &regex::Captures<'_>| {
                match &capture[1] {
                    "name" => name,
                    "crate_name" => &crate_name,
                    "application_id" => &application_id,
                    "dependency" => &dependency,
                    "patch" => &patch,
                    _ => unreachable!("only declared template placeholders match"),
                }
                .to_owned()
            });

            (*path, content.into_owned())
        })
        .collect();

    files.push((
        ".agents/skills/rake-gpui/SKILL.md",
        crate::lint::agent_skill(),
    ));

    let staging = if git {
        let staging = tempfile::Builder::new()
            .prefix(".rake-new-")
            .tempdir_in(&parent)?;

        let output = Command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .args(["init", "--quiet", "--template="])
            .arg(staging.path())
            .output()?;

        if !output.status.success() {
            return Err(format!(
                "git init failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }

        Some(staging)
    } else {
        None
    };

    let staged_git = staging.as_ref().map(|staging| staging.path().join(".git"));

    install(&directory, &files, staged_git.as_deref())?;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "name": name, "path": directory, "application_id": application_id,
                "git": git, "next_steps": [format!("cd {name}"), "rake dev".to_owned(), "rake dev --target web".to_owned()]
            })
        );
    } else {
        println!(
            "Created {}\n\n  cd {name}\n  rake dev\n  rake dev --target web",
            directory.display()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    //! Covers: registry SDK selection, motion patch sources, portable names and rollback after a
    //! partial write.
    //! Real: name validation and filesystem. Doubles: conflicting template input.
    //! Requires: temporary directory access; no network or compiler.
    use super::*;

    fn parse_dependency(source: &Source, motion: bool) -> toml::Value {
        toml::from_str(&format!("rake = {}", source.dependency(motion).unwrap())).unwrap()
    }

    fn parse_patch(source: &Source) -> toml::Value {
        toml::from_str(&source.motion_patch().unwrap()).unwrap()
    }

    #[test]
    fn registry_scaffold_uses_the_verified_sdk_release() {
        let dependency = parse_dependency(&Source::Registry(registry_version().unwrap()), false);

        assert_eq!(dependency["rake"]["package"].as_str(), Some("rake-app"));
        assert_eq!(
            dependency["rake"]["version"].as_str(),
            Some("=0.1.0-alpha.7")
        );
        assert!(dependency["rake"].get("features").is_none());
    }

    #[test]
    fn motion_enables_the_feature_and_patches_from_the_same_source() {
        let registry = Source::Registry("=0.1.0-alpha.7".to_owned());
        let dependency = parse_dependency(&registry, true);
        let patch = parse_patch(&registry);
        let gpui = &patch["patch"]["crates-io"]["gpui-pre"];

        assert_eq!(
            dependency["rake"]["features"].as_array().unwrap(),
            &[toml::Value::from("motion")]
        );
        assert_eq!(gpui["git"].as_str(), Some(RAKE_GIT));
        assert_eq!(gpui["tag"].as_str(), Some("v0.1.0-alpha.7"));

        let revision = "0123456789abcdef0123456789abcdef01234567";
        let patch = parse_patch(&Source::Git(revision.to_owned()));
        let gpui = &patch["patch"]["crates-io"]["gpui-pre"];

        assert_eq!(gpui["git"].as_str(), Some(RAKE_GIT));
        assert_eq!(gpui["rev"].as_str(), Some(revision));
    }

    #[test]
    fn motion_with_a_local_checkout_patches_its_vendored_gpui() {
        let checkout = tempfile::tempdir().unwrap();
        let rake = checkout.path().join("crates/rake");
        let vendored = checkout.path().join("vendor/gpui-pre");

        fs::create_dir_all(&rake).unwrap();
        fs::create_dir_all(&vendored).unwrap();

        let patch = parse_patch(&Source::Path(rake.canonicalize().unwrap()));

        assert_eq!(
            patch["patch"]["crates-io"]["gpui-pre"]["path"].as_str(),
            vendored.canonicalize().unwrap().to_str()
        );

        let missing = tempfile::tempdir().unwrap();
        let rake = missing.path().join("crates/rake");

        fs::create_dir_all(&rake).unwrap();
        assert!(Source::Path(rake).motion_patch().is_err());
    }

    #[test]
    fn validates_portable_cargo_names() {
        for name in ["my-app", "my_app", "Hello2"] {
            validate_name(name).unwrap();
        }

        for name in [
            "",
            ".",
            "..",
            "../app",
            "foo/bar",
            "foo\\bar",
            "/tmp/app",
            "1app",
            "hello world",
            "gen",
            "Self",
            "CON",
            "lpt1",
            "rake",
            "std",
            "core",
            "alloc",
            "proc-macro",
            "proc_macro",
            "test",
            "a\n",
            "éclair",
        ] {
            assert!(validate_name(name).is_err(), "accepted {name:?}");
        }
    }

    #[test]
    fn git_revision_requires_a_full_hash() {
        assert!(validate_revision("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(validate_revision("main").is_err());
        assert!(validate_revision("").is_err());
    }

    #[test]
    fn failed_install_removes_only_created_files_and_directories() {
        let parent = tempfile::tempdir().unwrap();

        let files = [
            ("src/lib.rs", "first".into()),
            ("src/lib.rs", "conflict".into()),
        ];

        let new = parent.path().join("new");

        assert!(install(&new, &files, None).is_err());
        assert!(!new.exists());

        let existing = parent.path().join("existing");

        fs::create_dir(&existing).unwrap();
        assert!(install(&existing, &files, None).is_err());
        assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);

        fs::write(existing.join("keep"), "user data").unwrap();
        assert!(install(&existing, &files, None).is_err());
        assert_eq!(
            fs::read_to_string(existing.join("keep")).unwrap(),
            "user data"
        );
    }
}
