//! Pagination links against what they retrieve (ETSI GS CIM 009 V1.9.1 clauses 5.5.9.1, 6.3.10,
//! 6.3.13): every `prev` and `next` link is followed and must return the previous or next page of
//! the same result, never the page that carried it. A count-only request (`limit=0`) retrieves
//! no elements and has no previous or next page, so it carries no pagination links. Generated
//! inputs over GET Query Entities, POST Query Entities, an EntityMap and Query Subscriptions,
//! memory store and in-process SQLite; no socket is opened and no context is fetched.

use super::entity_map_paging_tests::{CTX, Fixture, MEADOW, Reply, fixture, page, seed, send, send_as};
use axum::http::StatusCode;
use serde_json::{Value, json};

fn generated(seed: u64, n: usize) -> Vec<u64> {
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(3_037_000_493);
            x >> 33
        })
        .collect()
}

/// (rel, target, limit, offset) of each pagination link.
fn links(r: &Reply) -> Vec<(String, String, usize, usize)> {
    r.links
        .iter()
        .filter(|l| l.contains("rel=\"prev\"") || l.contains("rel=\"next\""))
        .map(|l| {
            let rel = if l.contains("rel=\"prev\"") { "prev" } else { "next" };
            let target = l.split('<').nth(1).unwrap().split('>').next().unwrap().to_string();
            let value = |name: &str| -> usize {
                let query = target.split('?').nth(1).unwrap();
                let found: Vec<&str> = query.split('&').filter_map(|p| p.strip_prefix(&format!("{name}="))).collect();
                assert_eq!(found.len(), 1, "{name} in {target}");
                found[0].parse().unwrap()
            };
            (rel.to_string(), target.clone(), value("limit"), value("offset"))
        })
        .collect()
}

/// Checks the links of the page at (limit, offset) over `all`, following each with `fetch`.
async fn check_links(
    r: &Reply,
    all: &[String],
    (limit, offset): (usize, usize),
    what: &str,
    fetch: impl AsyncFn(&str) -> Reply,
) -> usize {
    let found = links(r);
    if limit == 0 {
        assert_eq!(found, vec![], "{what}: a count-only response has no previous or next page");
        return 0;
    }
    let want_prev = (offset > 0).then(|| offset.saturating_sub(limit));
    let want_next = (offset + limit < all.len()).then_some(offset + limit);
    let rels = |rel: &str| found.iter().filter(|l| l.0 == rel).map(|l| l.3).collect::<Vec<_>>();
    assert_eq!(
        (rels("prev"), rels("next")),
        (want_prev.into_iter().collect(), want_next.into_iter().collect()),
        "{what}"
    );
    for (rel, target, link_limit, link_offset) in &found {
        assert_eq!(*link_limit, limit, "{what}: {target}");
        assert_ne!(*link_offset, offset, "{what}: the {rel} link is the page itself: {target}");
        let followed = fetch(target).await;
        assert_eq!(followed.status, StatusCode::OK, "{what}: {target}: {}", followed.body);
        let end = (link_offset + limit).min(all.len());
        assert_eq!(page(&followed), all[*link_offset..end].to_vec(), "{what}: {rel} {target}");
    }
    found.len()
}

const GET: &str = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true";
const POST: &str = "/ngsi-ld/v1/entityOperations/query?local=true";

fn post_body() -> Value {
    json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25"})
}

async fn post(f: &Fixture, uri: &str) -> Reply {
    send_as(f, MEADOW, "POST", uri, (None, Some(CTX), "application/json"), Some(post_body())).await
}

/// Seeds `n` generated hives and returns the full result of the query, in its order.
async fn seeded(f: &Fixture, seed_value: u64, n: usize) -> Vec<String> {
    let names: Vec<String> = (0..n).map(|i| format!("p{i:02}")).collect();
    let weights = generated(seed_value, n);
    let hives: Vec<(&str, i64)> =
        names.iter().map(String::as_str).zip(weights.iter().map(|w| (w % 60) as i64)).collect();
    seed(f, MEADOW, &hives).await;
    let r = send(f, MEADOW, "GET", &format!("{GET}&limit=1000"), None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    page(&r)
}

#[tokio::test]
async fn every_link_of_a_query_retrieves_the_neighbouring_page_and_count_only_has_none() {
    let (mut followed, mut count_only) = (0, 0);
    for sqlite in [false, true] {
        for (seed_value, n) in [(3_u64, 0_usize), (11, 5), (29, 9)] {
            let f = fixture(sqlite);
            let all = seeded(&f, seed_value, n).await;
            for limit in 0..=4 {
                for offset in 0..=all.len() + 1 {
                    let what = format!("sqlite={sqlite} n={n} matching={} limit={limit} offset={offset}", all.len());
                    let paging = format!("limit={limit}&offset={offset}&count=true");
                    let end = (offset + limit).min(all.len()).max(offset.min(all.len()));
                    let expected = all[offset.min(all.len())..end].to_vec();
                    let r = send(&f, MEADOW, "GET", &format!("{GET}&{paging}"), None, None).await;
                    assert_eq!((r.status, r.count), (StatusCode::OK, Some(all.len())), "GET {what}: {}", r.body);
                    assert_eq!(page(&r), expected, "GET {what}");
                    let get = async |t: &str| send(&f, MEADOW, "GET", t, None, None).await;
                    followed += check_links(&r, &all, (limit, offset), &format!("GET {what}"), get).await;
                    let r = post(&f, &format!("{POST}&{paging}")).await;
                    assert_eq!((r.status, r.count), (StatusCode::OK, Some(all.len())), "POST {what}: {}", r.body);
                    assert_eq!(page(&r), expected, "POST {what}");
                    let again = async |t: &str| post(&f, t).await;
                    followed += check_links(&r, &all, (limit, offset), &format!("POST {what}"), again).await;
                    count_only += usize::from(limit == 0 && offset > 0);
                }
            }
        }
    }
    assert!(followed > 100 && count_only > 20, "{followed} {count_only}");
}

#[tokio::test]
async fn a_count_only_request_over_an_entity_map_carries_no_pagination_links() {
    for sqlite in [false, true] {
        let f = fixture(sqlite);
        let all = seeded(&f, 47, 8).await;
        assert!(all.len() >= 3, "{all:?}");
        let r = send(&f, MEADOW, "GET", &format!("{GET}&limit=1&entityMap=true"), None, None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        for offset in 0..=all.len() + 1 {
            let paging = format!("limit=0&offset={offset}&count=true");
            let r = send(&f, MEADOW, "GET", &format!("{GET}&{paging}"), Some(&map), None).await;
            let what = format!("sqlite={sqlite} GET map offset={offset}");
            assert_eq!((r.status, r.count, r.body.clone()), (StatusCode::OK, Some(all.len()), json!([])), "{what}");
            assert_eq!(links(&r), vec![], "{what}");
            assert_eq!(r.map.as_deref(), Some(map.as_str()), "{what}");
            let r = send_as(
                &f,
                MEADOW,
                "POST",
                &format!("{POST}&{paging}"),
                (Some(&map), Some(CTX), "application/json"),
                Some(post_body()),
            )
            .await;
            let what = format!("sqlite={sqlite} POST map offset={offset}");
            assert_eq!((r.status, r.count, r.body.clone()), (StatusCode::OK, Some(all.len()), json!([])), "{what}");
            assert_eq!(links(&r), vec![], "{what}");
        }
    }
}

#[tokio::test]
async fn query_subscriptions_links_follow_the_same_rule() {
    let f = fixture(true);
    let n = 5;
    let mut all = Vec::new();
    for i in 0..n {
        let id = format!("urn:ngsi-ld:Subscription:p{i}");
        let sub = json!({"id": id, "type": "Subscription", "entities": [{"type": "Hive"}],
            "notification": {"endpoint": {"uri": "http://127.0.0.1:1/n"}}});
        let r = send(&f, MEADOW, "POST", "/ngsi-ld/v1/subscriptions", None, Some(sub)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let r = send(&f, MEADOW, "GET", "/ngsi-ld/v1/subscriptions?limit=1000", None, None).await;
    for s in r.body.as_array().unwrap() {
        all.push(s["id"].as_str().unwrap().to_string());
    }
    assert_eq!(all.len(), n);
    let ids = |r: &Reply| -> Vec<String> {
        r.body.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
    };
    for limit in 0..=3 {
        for offset in 0..=n + 1 {
            let uri = format!("/ngsi-ld/v1/subscriptions?limit={limit}&offset={offset}&count=true");
            let r = send(&f, MEADOW, "GET", &uri, None, None).await;
            let what = format!("subscriptions limit={limit} offset={offset}");
            assert_eq!((r.status, r.count), (StatusCode::OK, Some(n)), "{what}");
            let found = links(&r);
            if limit == 0 {
                assert_eq!(found, vec![], "{what}");
                continue;
            }
            for (rel, target, link_limit, link_offset) in found {
                assert_eq!((link_limit, link_offset == offset), (limit, false), "{what}: {rel} {target}");
                let followed = send(&f, MEADOW, "GET", &target, None, None).await;
                let end = (link_offset + limit).min(n);
                assert_eq!(ids(&followed), all[link_offset..end].to_vec(), "{what}: {rel} {target}");
            }
        }
    }
}
