//! Entity identifiers in a request over an EntityMap (ETSI GS CIM 009 V1.9.1 clauses 5.5.14,
//! 5.7.2.4, 5.5.9.3, 4.3.6.7; Table 5.2.33-1): they narrow the result to the map's Entities with
//! those identifiers, never admit an Entity the map does not hold, and only the Entities they
//! target are re-checked, so a map Entity they do not target is never removed. POST selectors
//! that pair identifiers with different Entity Types are refused. Synthetic beehives and
//! generated inputs; memory store and in-process SQLite; no socket is opened and no context is
//! fetched.

use super::entity_map_paging_tests::{
    CTX, Fixture, MEADOW, Reply, fixture, held, on_both, page, seed, send, send_as, set_weight, strings, urn,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// A small deterministic generator, so every case below is reproducible from its seed.
fn generated(seed: u64, n: usize) -> Vec<u64> {
    let mut x = seed.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(3_037_000_493);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            x >> 33
        })
        .collect()
}

/// The target of the `next` link, exactly as emitted.
fn next_href(r: &Reply) -> Option<String> {
    let link = r.links.iter().find(|l| l.contains("rel=\"next\""))?;
    Some(link[link.find('<').unwrap() + 1..link.find('>').unwrap()].to_string())
}

#[derive(Clone, Copy, Debug)]
enum Binding {
    Get,
    Post,
}

/// The Query of `type=Hive&q=weight>25`, with the given selector identifiers when any.
fn hive_query(ids: &[String]) -> Value {
    let selector = match ids.is_empty() {
        true => json!({"type": "Hive"}),
        false => json!({"type": "Hive", "id": ids}),
    };
    json!({"type": "Query", "entities": [selector], "q": "weight>25"})
}

/// Sends `uri` (a first request or an emitted link) over `map` in `binding`: GET with the Link
/// and map headers, POST with the same headers and `body`.
async fn over(f: &Fixture, binding: Binding, uri: &str, map: &str, body: &Value) -> Reply {
    match binding {
        Binding::Get => send(f, MEADOW, "GET", uri, Some(map), None).await,
        Binding::Post => {
            send_as(f, MEADOW, "POST", uri, (Some(map), Some(CTX), "application/json"), Some(body.clone())).await
        }
    }
}

#[tokio::test]
async fn following_the_emitted_links_returns_the_targeted_map_entities_that_still_fit() {
    // So the grid cannot pass vacuously.
    let (mut kept_untargeted, mut outsiders_asked, mut longest_walk) = (0, 0, 0);
    for sqlite in [false, true] {
        for seed_value in [3_u64, 11, 29] {
            let f = fixture(sqlite);
            let names: Vec<String> = (0..16).map(|n| format!("g{n:02}")).collect();
            let start: Vec<i64> = generated(seed_value, names.len()).iter().map(|x| (x % 60) as i64).collect();
            let hives: Vec<(&str, i64)> = names.iter().map(String::as_str).zip(start.iter().copied()).collect();
            seed(&f, MEADOW, &hives).await;
            // The map holds the hives that fit at creation, in creation order.
            let roster: Vec<&str> = hives.iter().filter(|(_, w)| *w > 25).map(|(n, _)| *n).collect();
            for (round, (binding, limit)) in
                [Binding::Get, Binding::Post].into_iter().flat_map(|b| (1..=3_usize).map(move |l| (b, l))).enumerate()
            {
                let what = format!("sqlite={sqlite} seed={seed_value} {binding:?} limit={limit}");
                let get_base = format!("/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true&limit={limit}");
                let post_base = format!("/ngsi-ld/v1/entityOperations/query?local=true&limit={limit}");
                let created = match binding {
                    Binding::Get => send(&f, MEADOW, "GET", &format!("{get_base}&entityMap=true"), None, None).await,
                    Binding::Post => {
                        let body = json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25", "entityMap": true});
                        send_as(&f, MEADOW, "POST", &post_base, (None, Some(CTX), "application/json"), Some(body)).await
                    }
                };
                assert_eq!(created.status, StatusCode::CREATED, "{what}: {}", created.body);
                let map = created.map.unwrap();
                // Outsiders: a hive that fits but came later, and an identifier nothing has.
                let late = format!("late{round}");
                seed(&f, MEADOW, &[(late.as_str(), 99)]).await;
                // Generated targets among all hives, plus the outsiders.
                let bits = generated(seed_value * 31 + round as u64, names.len());
                let mut targeted: Vec<&str> =
                    names.iter().zip(&bits).filter(|(_, b)| *b % 3 != 0).map(|(n, _)| n.as_str()).collect();
                targeted.extend([late.as_str(), "ghost"]);
                outsiders_asked += 2;
                // Generated changes to every hive, targeted or not.
                let now: Vec<i64> =
                    generated(seed_value * 97 + round as u64, names.len()).iter().map(|x| (x % 60) as i64).collect();
                for (name, weight) in names.iter().zip(&now) {
                    set_weight(&f, MEADOW, name, *weight).await;
                }
                let weight = |name: &str| names.iter().position(|n| n == name).map(|i| now[i]).unwrap();
                let fits = |name: &str| weight(name) > 25;
                // The model, from the reading of clauses 5.5.14 and 4.3.6.7.
                let expected: Vec<String> =
                    roster.iter().filter(|n| targeted.contains(n)).filter(|n| fits(n)).map(|n| n.to_string()).collect();
                let removed: BTreeSet<&str> =
                    roster.iter().filter(|n| targeted.contains(n) && !fits(n)).copied().collect();
                kept_untargeted += roster.iter().filter(|n| !targeted.contains(n) && !fits(n)).count();
                // The first request, then every emitted `next` link as it is.
                let ids: Vec<String> = targeted.iter().map(|n| urn(n)).collect();
                let body = hive_query(&ids);
                let mut uri = match binding {
                    Binding::Get => format!("{get_base}&id={}&offset=0", ids.join(",")),
                    Binding::Post => format!("{post_base}&offset=0"),
                };
                let (mut walked, mut pages) = (Vec::new(), 0);
                loop {
                    let r = over(&f, binding, &uri, &map, &body).await;
                    assert_eq!(
                        (r.status, r.map.as_deref()),
                        (StatusCode::OK, Some(map.as_str())),
                        "{what} {uri}: {}",
                        r.body
                    );
                    assert!(page(&r).len() <= limit, "{what} {uri}");
                    walked.extend(page(&r));
                    pages += 1;
                    match next_href(&r) {
                        Some(href) => uri = href,
                        None => break,
                    }
                }
                longest_walk = longest_walk.max(pages);
                assert_eq!(walked, expected, "{what}");
                let remaining: Vec<String> =
                    roster.iter().filter(|n| !removed.contains(*n)).map(|n| n.to_string()).collect();
                let mut remaining = remaining;
                remaining.sort();
                assert_eq!(held(&f, MEADOW, &map).await, remaining, "{what}");
                // Restore the starting weights for the next map, and retire this round's late
                // hive so that the next map, made from the same starting state, leaves it out.
                for (name, w) in &hives {
                    set_weight(&f, MEADOW, name, *w).await;
                }
                set_weight(&f, MEADOW, &late, 1).await;
            }
        }
    }
    assert!(kept_untargeted > 0 && outsiders_asked > 0 && longest_walk >= 3, "{kept_untargeted} {longest_walk}");
}

/// POST over `map` with the given selectors and `q=weight>25`.
async fn post_over(f: &Fixture, map: &str, entities: Value) -> Reply {
    let body = json!({"type": "Query", "entities": entities, "q": "weight>25"});
    let uri = "/ngsi-ld/v1/entityOperations/query?local=true&limit=10";
    send_as(f, MEADOW, "POST", uri, (Some(map), Some(CTX), "application/json"), Some(body)).await
}

#[tokio::test]
async fn post_selectors_pair_identifiers_with_their_own_types() {
    on_both(async |f| {
        seed(&f, MEADOW, &[("a", 30), ("b", 40), ("c", 50), ("d", 60)]).await;
        for (name, weight) in [("x", 70), ("y", 80)] {
            let e = json!({"id": format!("urn:ngsi-ld:Apiary:{name}"), "type": "Apiary", "weight": {"type": "Property", "value": weight}});
            assert_eq!(send(&f, MEADOW, "POST", "/ngsi-ld/v1/entities", None, Some(e)).await.status, StatusCode::CREATED);
        }
        // One type: identifiers of several selectors together, as a string or an array; a
        // selector without identifiers targets the whole map; a type by its IRI is the same type.
        let body = json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25", "entityMap": true});
        let uri = "/ngsi-ld/v1/entityOperations/query?local=true&limit=10";
        let map = send_as(&f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(body)).await.map.unwrap();
        let iri = "https://vocab.example.invalid/apiary#Hive";
        let cases = [
            (json!([{"type": "Hive", "id": [urn("a")]}, {"type": "Hive", "id": urn("c")}]), vec!["a", "c"]),
            (json!([{"type": "Hive"}, {"type": "Hive", "id": urn("a")}]), vec!["a", "b", "c", "d"]),
            (json!([{"type": "Hive", "id": urn("b")}, {"type": iri, "id": [urn("d"), urn("b")]}]), vec!["b", "d"]),
        ];
        for (entities, expected) in cases {
            let r = post_over(&f, &map, entities.clone()).await;
            assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&expected)), "{entities}: {}", r.body);
        }
        // Two types: identifiers paired with one type while the other selector is open, or with
        // different types, would make what is targeted depend on each Entity's current types.
        let body = json!({"type": "Query", "entities": [{"type": "Hive"}, {"type": "Apiary"}], "q": "weight>25"});
        let r = send_as(&f, MEADOW, "POST", "/ngsi-ld/v1/entityMaps?local=true", (None, Some(CTX), "application/json"), Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let mixed = r.map.unwrap();
        set_weight(&f, MEADOW, "a", 1).await;
        for entities in [
            json!([{"type": "Hive", "id": urn("a")}, {"type": "Apiary"}]),
            json!([{"type": "Hive", "id": urn("a")}, {"type": "Apiary", "id": "urn:ngsi-ld:Apiary:x"}]),
        ] {
            let r = post_over(&f, &mixed, entities.clone()).await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{entities}: {}", r.body);
            assert!(r.map.is_none());
        }
        assert_eq!(held(&f, MEADOW, &mixed).await.len(), 6, "refused before anything was checked");
        let r = post_over(&f, &mixed, json!([{"type": "Hive"}, {"type": "Apiary"}])).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["b", "c", "d", "x", "y"])));
        // Creating a map with such selectors is a plain selection: the new map holds exactly it.
        let body = json!({"type": "Query", "entities": [{"type": "Hive", "id": urn("c")}, {"type": "Apiary"}],
                          "q": "weight>25", "entityMap": true});
        let r = send_as(&f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(body)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::CREATED, strings(&["c", "x", "y"])), "{}", r.body);
        // Malformed identifiers are BadRequestData, with or without a map.
        for id in [json!(5), json!([]), json!([urn("a"), 5]), json!("not a uri")] {
            let r = post_over(&f, &map, json!([{"type": "Hive", "id": id}])).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{id}: {}", r.body);
        }
        // Without a map an array of identifiers selects those Entities, as the string form does.
        let body = json!({"type": "Query", "entities": [{"type": "Hive", "id": [urn("b"), urn("d")]}]});
        let r = send(&f, MEADOW, "POST", "/ngsi-ld/v1/entityOperations/query", None, Some(body)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["b", "d"])), "{}", r.body);
    })
    .await;
}
