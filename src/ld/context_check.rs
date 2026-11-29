//! The response @context question behind 74 failures of the ETSI v1.8.1 suite (docs/CONFORMANCE.md):
//! Antares Core answers with `[user context, core context]` (clause 5.2.3), the suite expects the user
//! context as sent (clause 4.4 makes the core context implicit). These tests expand both candidate
//! responses as plain JSON-LD, with exactly the `@context` each carries and nothing added, from the
//! frozen bytes in conformance/fixtures/etsi-contexts/. The last tests pin `Ld::body_context`: the
//! wrapper form is used only where the frozen bytes show the core context already last, with
//! controls for every case that keeps `[user, core]`.

use super::{CORE_CONTEXT_URL, Ld, LdContext};
use serde_json::{Map, Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/conformance/fixtures/etsi-contexts/");
const CIM: &str = "https://forge.etsi.org/rep/cim/ngsi-ld-test-suite/-/raw/develop/resources/jsonld-contexts/";
const DATA: &str = "https://forge.etsi.org/rep/data/ngsi-ld-test-suite/-/raw/develop/resources/jsonld-contexts/";

fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(format!("{FIXTURES}{name}")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// An offline loader serving the suite's contexts: the URL the tests send (`rep/cim/`) with the
/// bytes of `compound`, and the suite context under both the old and the new path.
fn loader_with(compound: &str) -> Ld {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 1).unwrap();
    ld.loader().insert(&format!("{CIM}ngsi-ld-test-suite-compound.jsonld"), fixture(compound));
    for base in [CIM, DATA] {
        ld.loader().insert(&format!("{base}ngsi-ld-test-suite.jsonld"), fixture("ngsi-ld-test-suite.jsonld"));
    }
    ld
}

/// Plain JSON-LD expansion with the response's own `@context` and nothing else.
async fn expand_as_sent(ld: &Ld, response: &Value, key: &str) -> Map<String, Value> {
    ld.loader().insert(key, json!({ "@context": response["@context"].clone() }));
    let ctx = LdContext { user: Vec::new(), key: key.to_string() };
    ld.expand_object(response.as_object().unwrap(), &ctx).await.unwrap()
}

fn with_context(response: &Value, context: Value) -> Value {
    let mut copy = response.clone();
    copy["@context"] = context;
    copy
}

#[test]
fn the_suite_compound_context_lists_the_official_core_context() {
    for name in ["compound-v1.8.1.jsonld", "compound-develop.jsonld"] {
        let entries = fixture(name)["@context"].as_array().cloned().unwrap();
        assert_eq!(entries.last(), Some(&json!(CORE_CONTEXT_URL)), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn both_candidate_responses_expand_to_the_same_graph() {
    let antares = fixture("response-001_01_02-antares.json");
    let scorpio = fixture("response-001_01_02-scorpio.json");
    for compound in ["compound-v1.8.1.jsonld", "compound-develop.jsonld"] {
        let ld = loader_with(compound);
        let as_sent = expand_as_sent(&ld, &antares, "urn:antares-test:ctx:a").await;
        // The same body with the suite's expectation: the user context only.
        let user_only = with_context(&antares, scorpio["@context"].clone());
        let expected = expand_as_sent(&ld, &user_only, "urn:antares-test:ctx:b").await;
        assert_eq!(as_sent, expected, "{compound}: [user, core] and [user] expand alike");
        // Scorpio's own response, with its own entity id, expands to the same graph.
        let mut theirs = expand_as_sent(&ld, &scorpio, "urn:antares-test:ctx:c").await;
        theirs.insert("@id".into(), as_sent["@id"].clone());
        assert_eq!(theirs, as_sent, "{compound}: Scorpio's response");
    }
}

/// The check is sensitive: without the core context (the suite context alone, as plain JSON-LD),
/// the NGSI-LD terms do not expand and the graph differs.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_core_context_the_graph_differs() {
    let antares = fixture("response-001_01_02-antares.json");
    let ld = loader_with("compound-v1.8.1.jsonld");
    let full = expand_as_sent(&ld, &antares, "urn:antares-test:ctx:d").await;
    let suite_only = with_context(&antares, json!(format!("{CIM}ngsi-ld-test-suite.jsonld")));
    let bare = expand_as_sent(&ld, &suite_only, "urn:antares-test:ctx:e").await;
    assert_ne!(full, bare);
    assert!(serde_json::to_string(&full).unwrap().contains("https://uri.etsi.org/ngsi-ld/hasValue"));
    assert!(!serde_json::to_string(&bare).unwrap().contains("https://uri.etsi.org/ngsi-ld/hasValue"));
}

const WRAPPER: &str = "https://example.org/contexts/wrapper.jsonld";
const OLDER_CORE: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld";

fn general(user: Vec<Value>) -> Value {
    let mut all = user;
    all.push(json!(CORE_CONTEXT_URL));
    Value::Array(all)
}

/// The suite's compound context, as frozen, is a wrapper with the core context last: it is sent
/// back alone, which is also what Scorpio sends for test 001_01_02.
#[tokio::test(flavor = "multi_thread")]
async fn the_suite_wrapper_is_sent_back_alone() {
    let scorpio = fixture("response-001_01_02-scorpio.json");
    let compound = format!("{CIM}ngsi-ld-test-suite-compound.jsonld");
    for name in ["compound-v1.8.1.jsonld", "compound-develop.jsonld"] {
        let ld = loader_with(name);
        let ctx = ld.context(Some(&json!(compound))).unwrap();
        ld.expand_term("name", &ctx).await.unwrap();
        assert_eq!(ld.body_context(&ctx), scorpio["@context"], "{name}");
    }
}

/// Controls: every context that does not itself end with the core context keeps `[user, core]`.
#[tokio::test(flavor = "multi_thread")]
async fn other_contexts_keep_the_core_context_appended() {
    let ld = loader_with("compound-v1.8.1.jsonld");
    let suite = format!("{CIM}ngsi-ld-test-suite.jsonld");
    let ctx = ld.context(Some(&json!(suite))).unwrap();
    ld.expand_term("name", &ctx).await.unwrap();
    assert_eq!(ld.body_context(&ctx), general(vec![json!(suite)]), "a plain context, no core inside");

    let cases = [
        ("core not last", json!([CORE_CONTEXT_URL, {"name": "https://example.org/name"}])),
        ("an older core", json!([{"name": "https://example.org/name"}, OLDER_CORE])),
        ("not an array", json!({"name": "https://example.org/name"})),
    ];
    for (what, inner) in cases {
        ld.loader().insert(WRAPPER, json!({ "@context": inner }));
        let ctx = ld.context(Some(&json!(WRAPPER))).unwrap();
        assert_eq!(ld.body_context(&ctx), general(vec![json!(WRAPPER)]), "{what}");
    }

    ld.loader().insert(WRAPPER, json!({ "@context": [{"name": "https://example.org/name"}, CORE_CONTEXT_URL] }));
    let inline = json!({"name": "https://example.org/name"});
    let ctx = ld.context(Some(&inline)).unwrap();
    assert_eq!(ld.body_context(&ctx), general(vec![inline]), "an inline context");
    let two = json!([WRAPPER, suite]);
    let ctx = ld.context(Some(&two)).unwrap();
    assert_eq!(ld.body_context(&ctx), general(vec![json!(WRAPPER), json!(suite)]), "two contexts");
    let ctx = ld.context(Some(&json!(WRAPPER))).unwrap();
    assert_eq!(ld.body_context(&ctx), json!([WRAPPER]), "the same wrapper, now ending with the core context");
    let unseen = "https://example.org/contexts/never-loaded.jsonld";
    let ctx = ld.context(Some(&json!(unseen))).unwrap();
    assert_eq!(ld.body_context(&ctx), general(vec![json!(unseen)]), "a document not loaded");
    assert_eq!(ld.body_context(&ld.core()), json!([CORE_CONTEXT_URL]), "no user context");
}
