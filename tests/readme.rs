//! The READMEs show their examples without what they need around them to compile; `docs/readme-examples.md` has them
//! with it, as lines that rustdoc hides, and is what the doctests compile.

use std::path::Path;

/// The code of every `rust` block in the Markdown file at `path`, relative to the crate.
fn examples(path: &str) -> Vec<String> {
    let markdown = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"));
    let mut examples = Vec::new();
    let mut example: Option<String> = None;
    let mut indent = "";
    for line in markdown.lines() {
        match &mut example {
            // A block in a list is indented as deep as its fence; its code is shown without that.
            None if line.trim_start().starts_with("```rust") => {
                indent = &line[..line.len() - line.trim_start().len()];
                example = Some(String::new());
            }
            Some(code) if line.strip_prefix(indent) == Some("```") => {
                examples.push(std::mem::take(code));
                example = None;
            }
            Some(code) => {
                code.push_str(line.strip_prefix(indent).unwrap_or(line));
                code.push('\n');
            }
            None => {}
        }
    }

    examples
}

/// The example as a reader sees it: without the lines rustdoc hides.
fn shown(code: &str) -> String {
    code.lines()
        .filter(|line| *line != "#" && !line.starts_with("# "))
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The code without its comments, which the German README translates.
fn without_comments(code: &str) -> String {
    code.lines()
        .flat_map(|line| {
            let comment = line
                .match_indices("//")
                .find(|(at, _)| *at == 0 || line[..*at].ends_with(char::is_whitespace));
            let code = comment.map_or(line, |(at, _)| &line[..at]);
            [code.trim_end(), "\n"]
        })
        .collect()
}

#[test]
fn the_readme_shows_the_examples_the_doctests_compile() {
    let compiled: Vec<String> = examples("docs/readme-examples.md")
        .iter()
        .map(|code| shown(code))
        .collect();

    assert_eq!(examples("README.md"), compiled);
}

#[test]
fn the_german_readme_shows_the_same_code_with_its_comments_translated() {
    let compiled: Vec<String> = examples("docs/readme-examples.md")
        .iter()
        .map(|code| without_comments(&shown(code)))
        .collect();
    let german: Vec<String> = examples("README.de.md")
        .iter()
        .map(|code| without_comments(code))
        .collect();

    assert_eq!(german, compiled);
}

#[test]
fn hidden_lines_and_comments_are_told_apart_from_code() {
    assert_eq!(
        shown("# fn main() {\n#\nlet a = 1;\n#[derive(Debug)]\n# }\n"),
        "let a = 1;\n#[derive(Debug)]\n"
    );
    assert_eq!(
        without_comments("let url = \"https://example.com\"; // where\n// all of it\n"),
        "let url = \"https://example.com\";\n\n"
    );
}
