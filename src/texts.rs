//! That each text the package shows people has its German in `lang/de.json`.

use std::collections::{BTreeMap, BTreeSet};

/// The texts a function's source holds, from its signature `from` to its end.
fn texts(source: &str, from: &str) -> BTreeSet<String> {
    let (_, body) = source.split_once(from).unwrap_or_else(|| panic!("no `{from}`"));
    let (body, _) = body.split_once("\n    }\n").unwrap_or((body, ""));

    body.split('"')
        .skip(1)
        .step_by(2)
        .map(|text| text.split("\\\n").map(str::trim_start).collect())
        .collect()
}

/// The texts a source's code spells with `text!`, leaving out its comments and their examples.
fn spelled(source: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| line.split("text!(\"").skip(1))
        .filter_map(|text| text.split_once("\")").map(|(text, _)| text.to_owned()))
        .collect()
}

/// The labels of the fields a source's inputs check, as a message about one says them. A required field needs one:
/// without it the message says the field's key, whose translation would be every form's of the application.
fn labels(source: &str) -> BTreeSet<String> {
    source
        .split("    #[validate(")
        .skip(1)
        .filter_map(|field| {
            let rules = field.lines().next().unwrap_or_default();
            let label = rules
                .split_once("label = \"")
                .and_then(|(_, label)| label.split_once('"'));
            assert!(label.is_some() || !rules.contains("required"), "no label: {rules}");
            label.map(|(label, _)| label.to_owned())
        })
        .collect()
}

#[test]
fn every_text_is_translated_into_german() {
    let german: BTreeMap<String, String> = serde_json::from_str(include_str!("../lang/de.json")).unwrap();
    let mut shown = texts(include_str!("refusal.rs"), "pub const fn message(");
    shown.extend(texts(include_str!("mcp.rs"), "    const fn description("));
    shown.extend(spelled(include_str!("operator.rs")));
    for source in [
        include_str!("http.rs"),
        include_str!("mcp.rs"),
        include_str!("operation.rs"),
    ] {
        let labels = labels(source);
        assert!(!labels.is_empty());
        shown.extend(labels);
    }

    assert_eq!(german.into_keys().collect::<BTreeSet<_>>(), shown);
}
