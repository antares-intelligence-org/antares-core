//! Entity identifiers and idPattern, surface by surface (ETSI GS CIM 009 V1.9.1):
//!
//! - An EntitySelector in a request body (the POST query and the temporal POST query, Table
//!   5.2.23-1; a subscription, clause 5.8.1.4) follows Table 5.2.33-1, "id takes precedence over
//!   idPattern": a selector that names identifiers selects those, and only a selector without
//!   identifiers is narrowed by its idPattern, which is validated either way.
//! - The flat `id` and `idPattern` parameters of GET Query Entities both apply (clause 5.7.2.4:
//!   "id is equal to any of the id(s)" and "id matches the id pattern").
//! - Matching Context Source Registrations (clause 5.12) takes the request's identifiers and id
//!   pattern, and the EntityInfo's id and idPattern, as separate alternatives.
//!
//! Each expectation is computed here from the clause, not from the broker's code. Generated
//! identifier sets, patterns and registrations; memory store and in-process SQLite; notifications
//! go to a receiver on 127.0.0.1 only; no context is fetched.

use super::csubscription_tests::{next, nothing, receiver};
use super::entity_map_paging_tests::{CTX, MEADOW, fixture, page, seed, send, send_as, urn};
use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::memory::MemoryStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;

fn generated(seed: u64, n: usize) -> Vec<u64> {
    let mut x = seed.wrapping_mul(3_202_034_522_624_059_733).wrapping_add(4_354_685_564_936_845_319);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            x >> 33
        })
        .collect()
}

/// A pattern matching exactly `names` among hive identifiers (none: a pattern matching nothing).
fn pattern_of(names: &[String]) -> String {
    match names.is_empty() {
        true => "^urn:ngsi-ld:Hive:none$".into(),
        false => format!("^urn:ngsi-ld:Hive:({})$", names.join("|")),
    }
}

fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn sorted(names: impl IntoIterator<Item = String>) -> Vec<String> {
    names.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
}

#[tokio::test]
async fn post_selectors_give_identifiers_precedence_and_get_parameters_apply_both() {
    let (mut ids_outside_pattern, mut pattern_outside_ids, mut both, mut cases) = (0, 0, 0, 0);
    for sqlite in [false, true] {
        let f = fixture(sqlite);
        let names: Vec<String> = (0..12).map(|n| format!("g{n:02}")).collect();
        let hives: Vec<(&str, i64)> = names.iter().map(|n| (n.as_str(), 30)).collect();
        seed(&f, MEADOW, &hives).await;
        for seed_value in [2_u64, 13, 31, 57] {
            let bits = generated(seed_value, 3 * names.len());
            let pick = |k: usize| -> Vec<String> {
                names
                    .iter()
                    .zip(&bits[k * names.len()..])
                    .filter(|(_, b)| *b % 3 == 0)
                    .map(|(n, _)| n.clone())
                    .collect()
            };
            let (ids, patterned, other) = (pick(0), pick(1), pick(2));
            let mut requested: Vec<String> = ids.iter().map(|n| urn(n)).collect();
            requested.push(urn("absent")); // an identifier no Entity has selects nothing
            let pattern = pattern_of(&patterned);
            ids_outside_pattern += ids.iter().filter(|n| !patterned.contains(n)).count();
            pattern_outside_ids += patterned.iter().filter(|n| !ids.contains(n)).count();
            let what = format!("sqlite={sqlite} seed={seed_value} ids={ids:?} pattern={patterned:?}");
            // EntitySelector (Table 5.2.33-1): the identifiers, not the pattern.
            let expected = sorted(ids.clone());
            // GET parameters (clause 5.7.2.4): identifiers that also match the pattern.
            let intersection = sorted(ids.iter().filter(|n| patterned.contains(n)).cloned());
            both += intersection.len();
            if requested.len() > 1 {
                let uri = format!(
                    "/ngsi-ld/v1/entities?type=Hive&id={}&idPattern={}&local=true&limit=1000",
                    requested.join(","),
                    encoded(&pattern)
                );
                let r = send(&f, MEADOW, "GET", &uri, None, None).await;
                assert_eq!(r.status, StatusCode::OK, "GET {what}: {}", r.body);
                assert_eq!(sorted(page(&r)), intersection, "GET {what}");
            }
            let post = async |entities: Value| {
                let body = json!({"type": "Query", "entities": entities});
                let uri = "/ngsi-ld/v1/entityOperations/query?local=true&limit=1000";
                send_as(&f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(body)).await
            };
            let r = post(json!([{"type": "Hive", "id": requested, "idPattern": pattern}])).await;
            assert_eq!(r.status, StatusCode::OK, "POST {what}: {}", r.body);
            assert_eq!(sorted(page(&r)), expected, "POST {what}");
            // Selectors are alternatives: one with identifiers, one narrowed by its pattern only.
            let r = post(json!([{"type": "Hive", "id": requested, "idPattern": pattern},
                {"type": "Hive", "idPattern": pattern_of(&other)}]))
            .await;
            assert_eq!(r.status, StatusCode::OK, "POST two selectors {what}: {}", r.body);
            assert_eq!(sorted(page(&r)), sorted(ids.iter().chain(&other).cloned()), "POST two selectors {what}");
            // The pattern alone still narrows.
            let r = post(json!([{"type": "Hive", "idPattern": pattern}])).await;
            assert_eq!(sorted(page(&r)), sorted(patterned.clone()), "POST pattern only {what}");
            cases += 1;
        }
        // The pattern is still validated where the identifiers take precedence over it.
        let body = json!({"type": "Query", "entities": [{"type": "Hive", "id": urn("g01"), "idPattern": "(ab"}]});
        let uri = "/ngsi-ld/v1/entityOperations/query?local=true";
        let r = send_as(&f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    }
    assert!(
        ids_outside_pattern > 4 && pattern_outside_ids > 4 && both > 2 && cases == 8,
        "{ids_outside_pattern} {pattern_outside_ids} {both}"
    );
}

fn memory_state() -> AppState {
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    AppState::new(ld, Arc::new(MemoryStore::in_memory()), "http://localhost".into(), Limits::default(), false)
}

async fn call(app: &crate::http::App, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_selector_with_identifiers_notifies_for_them_whatever_its_id_pattern() {
    let (mut notified, mut silent) = (0, 0);
    for seed_value in [5_u64, 23, 41, 67] {
        let app = crate::http::app(memory_state());
        let (port, mut rx) = receiver().await;
        let names: Vec<String> = (0..6).map(|n| format!("s{seed_value}x{n}")).collect();
        let bits = generated(seed_value, 2 * names.len());
        let ids: Vec<String> = names.iter().zip(&bits).filter(|(_, b)| *b % 2 == 0).map(|(n, _)| n.clone()).collect();
        let patterned: Vec<String> =
            names.iter().zip(&bits[names.len()..]).filter(|(_, b)| *b % 2 == 0).map(|(n, _)| n.clone()).collect();
        let sub = json!({"type": "Subscription",
            "entities": [{"type": "Hive", "id": ids.iter().map(|n| urn(n)).collect::<Vec<_>>(),
                "idPattern": pattern_of(&patterned)}],
            "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/subscriptions", Some(sub)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        for name in &names {
            let hive = json!({"id": urn(name), "type": "Hive", "weight": {"type": "Property", "value": 1}});
            assert_eq!(call(&app, "POST", "/ngsi-ld/v1/entities", Some(hive)).await.0, StatusCode::CREATED);
            if ids.contains(name) {
                let got = next(&mut rx).await;
                let data: Vec<&str> =
                    got["data"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
                assert_eq!(data, [urn(name)], "seed={seed_value} ids={ids:?} pattern={patterned:?}");
                notified += usize::from(!patterned.contains(name));
            } else {
                nothing(&mut rx).await;
                silent += usize::from(patterned.contains(name));
            }
        }
    }
    assert!(notified > 0 && silent > 0, "{notified} {silent}");
}

#[tokio::test]
async fn the_temporal_query_applies_the_same_precedence() {
    // The temporal API needs the SQLite store.
    let f = fixture(true);
    let app = f.app.clone();
    let names: Vec<String> = (0..8).map(|n| format!("t{n}")).collect();
    for name in &names {
        let hive = json!({"id": urn(name), "type": "Hive",
            "weight": [{"type": "Property", "value": 1, "observedAt": "2026-01-10T08:00:00Z"}]});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(hive)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    for seed_value in [7_u64, 19, 43] {
        let bits = generated(seed_value, 2 * names.len());
        let ids: Vec<String> = names.iter().zip(&bits).filter(|(_, b)| *b % 2 == 0).map(|(n, _)| n.clone()).collect();
        let patterned: Vec<String> =
            names.iter().zip(&bits[names.len()..]).filter(|(_, b)| *b % 2 == 0).map(|(n, _)| n.clone()).collect();
        if ids.is_empty() {
            continue;
        }
        let query = json!({"type": "Query",
            "entities": [{"type": "Hive", "id": ids.iter().map(|n| urn(n)).collect::<Vec<_>>(),
                "idPattern": pattern_of(&patterned)}],
            "temporalQ": {"timerel": "after", "timeAt": "2025-01-01T00:00:00Z"}});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", Some(query)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let found = sorted(body.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()));
        assert_eq!(found, sorted(ids.iter().map(|n| urn(n))), "seed={seed_value} ids={ids:?} pattern={patterned:?}");
    }
}

/// Clause 5.12, written out here independently: an EntityInfo matches when the type selector
/// matches and one of five conditions holds. Identifiers and id pattern are matched "if
/// present", so a request with neither is matched on the type selector alone.
fn clause_5_12(info: (Option<&str>, Option<&str>), ids: &[String], pattern: Option<&str>) -> bool {
    let re = |p: &str| regex::Regex::new(p).unwrap();
    let (info_id, info_pattern) = info;
    (ids.is_empty() && pattern.is_none())
        || (info_id.is_none() && info_pattern.is_none())
        || info_id.is_some_and(|i| ids.iter().any(|x| x == i))
        || info_pattern.is_some_and(|p| ids.iter().any(|x| re(p).is_match(x)))
        || pattern.is_some_and(|p| info_id.is_some_and(|i| re(p).is_match(i)))
        || (pattern.is_some() && info_pattern.is_some())
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_matches_identifiers_and_patterns_as_clause_5_12_alternatives() {
    let ward = |n: &str| format!("urn:ngsi-ld:Ward:{n}");
    let one = |n: &str| format!("^urn:ngsi-ld:Ward:{n}$");
    let names = ["a", "b", "c", "d", "e"];
    let (mut matched, mut unmatched, mut both_members) = (0, 0, 0);
    for seed_value in [3_u64, 29, 71] {
        let app = crate::http::app(memory_state());
        let bits = generated(seed_value, 40);
        // Registrations with an EntityInfo of every shape: neither, id, idPattern, both.
        let mut infos: Vec<(Option<String>, Option<String>)> = vec![(None, None)];
        for k in 0..6 {
            let id = (!bits[k].is_multiple_of(3)).then(|| ward(names[(bits[k + 6] % 5) as usize]));
            let pattern = (bits[k + 12].is_multiple_of(2)).then(|| one(names[(bits[k + 18] % 5) as usize]));
            both_members += usize::from(id.is_some() && pattern.is_some());
            infos.push((id, pattern));
        }
        for (n, (id, pattern)) in infos.iter().enumerate() {
            let mut info = json!({"type": "Ward"});
            if let Some(id) = id {
                info["id"] = json!(id);
            }
            if let Some(p) = pattern {
                info["idPattern"] = json!(p);
            }
            let reg = json!({"id": format!("urn:ngsi-ld:ContextSourceRegistration:{n}"), "type": "ContextSourceRegistration",
                "information": [{"entities": [info]}], "endpoint": "http://wards.example.invalid:1026"});
            let (status, body) = call(&app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(reg)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        for q in 0..6 {
            let ids: Vec<String> =
                names.iter().filter(|_| bits[24 + q].is_multiple_of(2)).take(1 + q % 2).map(|n| ward(n)).collect();
            let ids = if ids.is_empty() && q % 3 != 0 { vec![ward(names[q % 5])] } else { ids };
            let pattern = (bits[30 + q].is_multiple_of(2)).then(|| one(names[(bits[34 + q % 6] % 5) as usize]));
            let mut params = String::new();
            if !ids.is_empty() {
                params.push_str(&format!("&id={}", ids.join(",")));
            }
            if let Some(p) = &pattern {
                params.push_str(&format!("&idPattern={}", encoded(p)));
            }
            let uri = format!("/ngsi-ld/v1/csourceRegistrations?type=Ward{params}");
            let (status, body) = call(&app, "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            let found: Vec<usize> = body
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().rsplit(':').next().unwrap().parse().unwrap())
                .collect();
            let expected: Vec<usize> = (0..infos.len())
                .filter(|n| clause_5_12((infos[*n].0.as_deref(), infos[*n].1.as_deref()), &ids, pattern.as_deref()))
                .collect();
            let mut found_sorted = found.clone();
            found_sorted.sort();
            assert_eq!(found_sorted, expected, "seed={seed_value} ids={ids:?} pattern={pattern:?} infos={infos:?}");
            matched += expected.len();
            unmatched += infos.len() - expected.len();
        }
    }
    assert!(matched > 10 && unmatched > 10 && both_members > 2, "{matched} {unmatched} {both_members}");
}

/// Clause 5.12 also governs Context Source subscriptions, whose `entities` are EntitySelectors:
/// the subscription's identifiers and its id pattern stay separate alternatives there, so a
/// registration matched only through the id pattern is notified although the selector names
/// identifiers.
#[tokio::test(flavor = "multi_thread")]
async fn a_context_source_subscription_matches_registrations_as_clause_5_12_says() {
    let ward = |n: &str| format!("urn:ngsi-ld:Ward:{n}");
    let one = |n: &str| format!("^urn:ngsi-ld:Ward:{n}$");
    let names = ["a", "b", "c", "d"];
    let (mut through_pattern, mut silent) = (0, 0);
    for seed_value in [11_u64, 47] {
        let app = crate::http::app(memory_state());
        let (port, mut rx) = receiver().await;
        let bits = generated(seed_value, 48);
        let ids = vec![ward(names[(bits[0] % 4) as usize])];
        let pattern = one(names[((bits[0] + 1 + bits[1] % 3) % 4) as usize]);
        let sub = json!({"type": "Subscription", "entities": [{"type": "Ward", "id": ids, "idPattern": pattern}],
            "notification": {"endpoint": {"uri": format!("http://127.0.0.1:{port}/n")}}});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/csourceSubscriptions", Some(sub)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        for n in 0..8 {
            let k = 2 + n * 5;
            let id = (!bits[k].is_multiple_of(3)).then(|| ward(names[(bits[k + 1] % 4) as usize]));
            let info_pattern = (bits[k + 2].is_multiple_of(3)).then(|| one(names[(bits[k + 3] % 4) as usize]));
            let mut info = json!({"type": "Ward"});
            if let Some(id) = &id {
                info["id"] = json!(id);
            }
            if let Some(p) = &info_pattern {
                info["idPattern"] = json!(p);
            }
            let reg_id = format!("urn:ngsi-ld:ContextSourceRegistration:s{seed_value}r{n}");
            let reg = json!({"id": reg_id, "type": "ContextSourceRegistration", "information": [{"entities": [info]}],
                "endpoint": "http://wards.example.invalid:1026"});
            let (status, body) = call(&app, "POST", "/ngsi-ld/v1/csourceRegistrations", Some(reg)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let what = format!("ids={ids:?} pattern={pattern} id={id:?} idPattern={info_pattern:?}");
            if clause_5_12((id.as_deref(), info_pattern.as_deref()), &ids, Some(&pattern)) {
                let got = next(&mut rx).await;
                assert_eq!(got["data"][0]["id"], json!(reg_id), "{what}");
                // Matched although no identifier of the subscription matches the registration.
                through_pattern += usize::from(!clause_5_12((id.as_deref(), info_pattern.as_deref()), &ids, None));
            } else {
                nothing(&mut rx).await;
                silent += 1;
            }
        }
    }
    assert!(through_pattern > 0 && silent > 0, "{through_pattern} {silent}");
}
