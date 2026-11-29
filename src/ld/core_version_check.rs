//! Which @context arrays that name two versions of the NGSI-LD core context a JSON-LD processor
//! accepts, from frozen bytes: the v1.8 core context in conformance/fixtures/etsi-contexts/ and
//! the vendored v1.9 one. This is the evidence behind the 046_20 reading in docs/CONFORMANCE.md:
//! both versions declare `@protected`, and three protected terms (`attributeCount`,
//! `attributeDetails`, `entityMap`) are defined differently, so JSON-LD 1.1 (Context Processing,
//! Create Term Definition, "protected term redefinition") rejects any context that processes one
//! after the other. A notification that kept a subscriber's v1.8 reference in front of the v1.9
//! core context would therefore not be processable.

use super::{CORE_CONTEXT_URL, Ld, LdContext};
use serde_json::{Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/conformance/fixtures/etsi-contexts/");
pub(crate) const CORE_V18: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld";
const MADE_UP: &str = "https://vocab.example.invalid/terms#label";

pub(crate) fn core_v18() -> Value {
    let text = std::fs::read_to_string(format!("{FIXTURES}ngsi-ld-core-context-v1.8.jsonld")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn offline() -> Ld {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
    ld.loader().insert(CORE_V18, core_v18());
    ld
}

/// Plain JSON-LD expansion of a one-attribute document with exactly `context` and nothing added.
async fn expand(ld: &Ld, context: Value, key: &str) -> Result<serde_json::Map<String, Value>, String> {
    ld.loader().insert(key, json!({ "@context": context.clone() }));
    let ctx = LdContext { user: Vec::new(), key: key.to_string() };
    let doc = json!({"id": "urn:ngsi-ld:Thing:t1", "type": "Thing",
        "label": {"type": "Property", "value": "x"}, "@context": context});
    ld.expand_object(doc.as_object().unwrap(), &ctx).await.map_err(|e| e.detail)
}

#[test]
fn the_two_core_versions_disagree_on_protected_terms() {
    let v18 = core_v18()["@context"].as_object().cloned().unwrap();
    let v19: Value = serde_json::from_str(super::CORE_CONTEXT_DOC).unwrap();
    let v19 = v19["@context"].as_object().cloned().unwrap();
    assert_eq!(v18.get("@protected"), Some(&json!(true)));
    assert_eq!(v19.get("@protected"), Some(&json!(true)));
    let mut differing: Vec<&str> =
        v18.keys().filter(|k| v19.contains_key(*k) && v18[*k] != v19[*k]).map(String::as_str).collect();
    differing.sort_unstable();
    assert_eq!(differing, ["attributeCount", "attributeDetails", "entityMap"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_core_version_at_a_time_is_processable() {
    let ld = offline();
    let custom = json!({"label": MADE_UP});
    for (n, context) in [
        json!([CORE_V18]),
        json!([CORE_CONTEXT_URL]),
        json!([custom.clone(), CORE_V18]),
        json!([custom.clone(), CORE_CONTEXT_URL]),
    ]
    .into_iter()
    .enumerate()
    {
        let expanded = expand(&ld, context.clone(), &format!("urn:antares-test:core:ok{n}")).await;
        let expanded = expanded.unwrap_or_else(|e| panic!("{context}: {e}"));
        assert!(expanded.keys().any(|k| k.ends_with("label")), "{context}");
    }
    let mixed = expand(&ld, json!([custom, CORE_CONTEXT_URL]), "urn:antares-test:core:label").await.unwrap();
    assert!(mixed.contains_key(MADE_UP), "the custom term maps to its made-up IRI");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_core_versions_together_are_rejected() {
    let ld = offline();
    let custom = json!({"label": MADE_UP});
    for (n, context) in [
        json!([CORE_V18, CORE_CONTEXT_URL]),
        json!([CORE_CONTEXT_URL, CORE_V18]),
        json!([custom, CORE_V18, CORE_CONTEXT_URL]),
    ]
    .into_iter()
    .enumerate()
    {
        let result = expand(&ld, context.clone(), &format!("urn:antares-test:core:bad{n}")).await;
        let error = result.expect_err(&format!("{context} must not be processable"));
        assert!(error.to_lowercase().contains("protected"), "{context}: {error}");
    }
}

/// Why the v1.8 reference cannot simply be echoed over output compacted with the v1.9 core
/// context: a receiver expanding with v1.8 alone reads terms that only v1.9 defines (here
/// `valueType`, Table 5.2.5-1 in V1.9.1) through the @vocab fallback, so the graph changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_v18_label_over_v19_compaction_changes_the_graph() {
    let ld = offline();
    let v19 = expand(&ld, json!([CORE_CONTEXT_URL]), "urn:antares-test:core:v19").await.unwrap();
    let doc = json!({"id": "urn:ngsi-ld:Thing:t1", "type": "Thing",
        "label": {"type": "Property", "value": "7", "valueType": "xsd:integer"}});
    for (key, context) in
        [("urn:antares-test:core:as-v19", CORE_CONTEXT_URL), ("urn:antares-test:core:as-v18", CORE_V18)]
    {
        ld.loader().insert(key, json!({ "@context": [context] }));
    }
    let read = |key: &'static str| {
        let ld = ld.clone();
        let doc = doc.clone();
        async move {
            let ctx = LdContext { user: Vec::new(), key: key.to_string() };
            ld.expand_object(doc.as_object().unwrap(), &ctx).await.unwrap()
        }
    };
    let as_v19 = serde_json::to_string(&read("urn:antares-test:core:as-v19").await).unwrap();
    let as_v18 = serde_json::to_string(&read("urn:antares-test:core:as-v18").await).unwrap();
    assert!(as_v19.contains("https://uri.etsi.org/ngsi-ld/hasValueType"), "{as_v19}");
    assert!(as_v18.contains("https://uri.etsi.org/ngsi-ld/default-context/valueType"), "{as_v18}");
    assert!(!v19.is_empty());
}
