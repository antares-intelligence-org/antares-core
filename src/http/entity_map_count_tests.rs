//! `count` over an EntityMap (ETSI GS CIM 009 V1.9.1 clauses 6.3.13, 4.13, 5.5.9.3, 5.5.14):
//! NGSILD-Results-Count is the number of the map's targeted Entities that fit now, "regardless of
//! how many entities are actually returned"; every targeted Entity is checked, those at or after
//! `offset` that no longer fit are removed, and those before `offset` are counted out but kept,
//! so the page the client is on keeps its positions. Generated inputs, GET and POST, memory store
//! and in-process SQLite; no socket is opened and no context is fetched.

use super::entity_map_paging_tests::{CTX, MEADOW, fixture, held, page, seed, send, send_as, set_weight, urn};
use axum::http::StatusCode;
use serde_json::json;

fn generated(seed: u64, n: usize) -> Vec<u64> {
    let mut x = seed.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(3_037_000_493);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            x >> 33
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Binding {
    Get,
    Post,
}

#[tokio::test]
async fn count_is_the_targeted_map_entities_that_fit_and_only_entities_from_the_offset_are_removed() {
    let (mut kept_before_offset, mut counted_requests) = (0, 0);
    for sqlite in [false, true] {
        for seed_value in [5_u64, 17, 41] {
            let f = fixture(sqlite);
            let names: Vec<String> = (0..14).map(|n| format!("c{n:02}")).collect();
            let start: Vec<i64> = generated(seed_value, names.len()).iter().map(|x| (x % 60) as i64).collect();
            let hives: Vec<(&str, i64)> = names.iter().map(String::as_str).zip(start.iter().copied()).collect();
            seed(&f, MEADOW, &hives).await;
            let roster: Vec<&str> = hives.iter().filter(|(_, w)| *w > 25).map(|(n, _)| *n).collect();
            for (round, binding) in [Binding::Get, Binding::Post, Binding::Get, Binding::Post].into_iter().enumerate() {
                let bits = generated(seed_value * 13 + round as u64, names.len() + 3);
                let limit = (bits[names.len()] % 4) as usize; // 0 to 3; 0 asks for the count only
                let with_ids = bits[names.len() + 1].is_multiple_of(2);
                let created = match binding {
                    Binding::Get => {
                        let uri = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true&limit=1&entityMap=true";
                        send(&f, MEADOW, "GET", uri, None, None).await
                    }
                    Binding::Post => {
                        let body = json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25", "entityMap": true});
                        let uri = "/ngsi-ld/v1/entityOperations/query?local=true&limit=1";
                        send_as(&f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(body)).await
                    }
                };
                assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
                let map = created.map.unwrap();
                let targeted: Vec<&str> = match with_ids {
                    true => names.iter().zip(&bits).filter(|(_, b)| *b % 3 != 0).map(|(n, _)| n.as_str()).collect(),
                    false => names.iter().map(String::as_str).collect(),
                };
                let now: Vec<i64> =
                    generated(seed_value * 7 + round as u64, names.len()).iter().map(|x| (x % 60) as i64).collect();
                for (name, weight) in names.iter().zip(&now) {
                    set_weight(&f, MEADOW, name, *weight).await;
                }
                let fits = |name: &str| now[names.iter().position(|n| n == name).unwrap()] > 25;
                let view: Vec<&str> = roster.iter().filter(|n| targeted.contains(n)).copied().collect();
                let offset = (bits[names.len() + 2] as usize) % (view.len() + 1);
                // The model.
                let count = view.iter().filter(|n| fits(n)).count();
                let page_model: Vec<String> =
                    view[offset..].iter().filter(|n| fits(n)).take(limit).map(|n| n.to_string()).collect();
                let gone: Vec<&str> = view[offset..].iter().filter(|n| !fits(n)).copied().collect();
                kept_before_offset += view[..offset].iter().filter(|n| !fits(n)).count();
                let mut remaining: Vec<String> =
                    roster.iter().filter(|n| !gone.contains(n)).map(|n| n.to_string()).collect();
                remaining.sort();
                // The request.
                let ids: Vec<String> = targeted.iter().map(|n| urn(n)).collect();
                let what = format!(
                    "sqlite={sqlite} seed={seed_value} {binding:?} limit={limit} offset={offset} ids={with_ids}"
                );
                let r = match binding {
                    Binding::Get => {
                        let id = if with_ids { format!("&id={}", ids.join(",")) } else { String::new() };
                        let uri = format!(
                            "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true&limit={limit}&offset={offset}&count=true{id}"
                        );
                        send(&f, MEADOW, "GET", &uri, Some(&map), None).await
                    }
                    Binding::Post => {
                        let selector =
                            if with_ids { json!({"type": "Hive", "id": ids}) } else { json!({"type": "Hive"}) };
                        let body = json!({"type": "Query", "entities": [selector], "q": "weight>25"});
                        let uri = format!(
                            "/ngsi-ld/v1/entityOperations/query?local=true&limit={limit}&offset={offset}&count=true"
                        );
                        send_as(&f, MEADOW, "POST", &uri, (Some(&map), Some(CTX), "application/json"), Some(body)).await
                    }
                };
                assert_eq!((r.status, r.map.as_deref()), (StatusCode::OK, Some(map.as_str())), "{what}: {}", r.body);
                assert_eq!(r.count, Some(count), "{what}");
                assert_eq!(page(&r), page_model, "{what}");
                assert_eq!(held(&f, MEADOW, &map).await, remaining, "{what}");
                counted_requests += 1;
                for (name, w) in &hives {
                    set_weight(&f, MEADOW, name, *w).await;
                }
            }
        }
    }
    assert!(kept_before_offset > 0 && counted_requests == 24, "{kept_before_offset} {counted_requests}");
}

#[tokio::test]
async fn limit_zero_with_count_returns_only_the_count_and_without_count_is_refused() {
    let f = fixture(true);
    seed(&f, MEADOW, &[("z1", 30), ("z2", 40), ("z3", 10)]).await;
    let base = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true";
    let r = send(&f, MEADOW, "GET", &format!("{base}&limit=1&entityMap=true"), None, None).await;
    let map = r.map.unwrap();
    let r = send(&f, MEADOW, "GET", &format!("{base}&limit=0&count=true"), Some(&map), None).await;
    assert_eq!(
        (r.status, r.body.clone(), r.count, r.map.as_deref()),
        (StatusCode::OK, json!([]), Some(2), Some(map.as_str()))
    );
    // limit=0 without count stays BadRequestData (clause 6.3.13), map or not.
    let r = send(&f, MEADOW, "GET", &format!("{base}&limit=0"), Some(&map), None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}
