//! The samples in `docs/guides/portable-views.md` are the sources CI compiles.
//!
//! A sample is a comment naming a file, or a `#region` of it, followed by a Rust
//! block. Run with `UPDATE_GUIDE=1` to copy the sources into the guide.

use std::fs;
use std::path::Path;

const GUIDE: &str = "docs/guides/portable-views.md";

/// The marked region of a source, or all of it below its header comment.
fn sample(source: &str, region: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = match region {
        Some(region) => {
            let start = format!("// snippet:{region}");
            let mut lines = source.lines();

            lines.find(|line| line.trim() == start)?;

            lines
                .take_while(|line| line.trim() != "// end snippet")
                .collect()
        }
        None => source
            .lines()
            .skip_while(|line| line.starts_with("//!") || line.is_empty())
            .collect(),
    };

    let indent = lines
        .iter()
        .filter(|line| !line.is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()?;

    let mut sample = String::new();

    for line in lines {
        sample.push_str(line.get(indent..).unwrap_or_default());
        sample.push('\n');
    }

    Some(sample)
}

#[test]
fn guide_samples_match_their_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

    let guide = fs::read_to_string(root.join(GUIDE))
        .unwrap()
        .replace("\r\n", "\n");

    let mut expected = String::new();
    let mut lines = guide.lines();
    let mut samples = 0;

    while let Some(line) = lines.next() {
        assert!(
            line.trim() != "```rust",
            "every Rust block in the guide needs a `<!-- sample: … -->` comment"
        );

        expected.push_str(line);
        expected.push('\n');

        let Some(name) = line
            .strip_prefix("<!-- sample: ")
            .and_then(|rest| rest.strip_suffix(" -->"))
        else {
            continue;
        };

        let (file, region) = match name.split_once('#') {
            Some((file, region)) => (file, Some(region)),
            None => (name, None),
        };

        let source = fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("{file}: {error}"))
            .replace("\r\n", "\n");

        let code = sample(&source, region).unwrap_or_else(|| panic!("no sample {name}"));

        expected.push_str("\n```rust\n");
        expected.push_str(&code);
        expected.push_str("```\n");
        samples += 1;

        // Drop the block the guide has now.
        let mut after = lines.clone();
        let next = after.find(|line| !line.is_empty());

        if next == Some("```rust") {
            after.find(|line| *line == "```");
            lines = after;
        }
    }

    assert!(samples > 0, "the guide has no samples");

    if std::env::var_os("UPDATE_GUIDE").is_some() {
        fs::write(root.join(GUIDE), expected).unwrap();
    } else {
        assert_eq!(
            guide, expected,
            "{GUIDE} differs from its sources; rerun with UPDATE_GUIDE=1"
        );
    }
}
