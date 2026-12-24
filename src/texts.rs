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

#[test]
fn every_text_is_translated_into_german() {
    let german: BTreeMap<String, String> = serde_json::from_str(include_str!("../lang/de.json")).unwrap();
    let mut shown = texts(include_str!("refusal.rs"), "pub const fn message(");
    shown.extend(texts(include_str!("mcp.rs"), "    const fn description("));

    assert_eq!(german.into_keys().collect::<BTreeSet<_>>(), shown);
}
