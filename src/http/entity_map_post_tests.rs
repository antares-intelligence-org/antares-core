//! Query Entities over an EntityMap through POST /entityOperations/query (ETSI GS CIM 009 V1.9.1
//! clauses 6.23, 5.7.2, 5.5.9.3, 5.5.14, 4.3.6.7; Tables 6.23.3.1-1, 5.2.23-1): the Query's
//! `entityMap` and `entityMapLifetime` members and the NGSILD-EntityMap header, 201 when a map is
//! created and 200 when one is used, the map's location in every response, the @context of an
//! application/ld+json body against the Link header, changed filters refused before the map is
//! touched, tenant isolation, and maps shared by both bindings since they carry one operation.
//! Synthetic beehives; each test runs on the memory store and on in-process SQLite; no socket is
//! opened and no context is fetched.

use super::entity_map_paging_tests::{
    CTX, CTX_COPY, Fixture, HIVES, MEADOW, ORCHARD, QUERY, Reply, first_page, held, on_both, page, seed, send, send_as,
    set_weight, strings, urn,
};
use crate::ld::CORE_CONTEXT_URL;
use axum::http::StatusCode;
use serde_json::{Value, json};

const POST: &str = "/ngsi-ld/v1/entityOperations/query?local=true&limit=2";

/// The Query of QUERY (`type=Hive&q=weight>25`), with `extra` members added.
fn query(extra: Value) -> Value {
    let mut body = json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25"});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// POST as application/json with the @context Link `context`.
async fn post(f: &Fixture, map: Option<&str>, uri: &str, context: Option<&str>, body: Value) -> Reply {
    send_as(f, MEADOW, "POST", uri, (map, context, "application/json"), Some(body)).await
}

/// POST as application/ld+json: the @context is the body's, and there is no Link header.
async fn post_ld(f: &Fixture, map: Option<&str>, uri: &str, body: Value) -> Reply {
    send_as(f, MEADOW, "POST", uri, (map, None, "application/ld+json"), Some(body)).await
}

/// The offset of the `rel` link, which points at the POST resource with the URL parameters.
fn offset(r: &Reply, rel: &str) -> Option<usize> {
    let found: Vec<&String> = r.links.iter().filter(|l| l.contains(&format!("rel=\"{rel}\""))).collect();
    assert!(found.len() <= 1, "{:?}", r.links);
    let value = found.first()?;
    assert!(value.contains("/ngsi-ld/v1/entityOperations/query?") && value.contains("local=true"), "{value}");
    let offset = value.split("offset=").nth(1).unwrap().split(['>', '&']).next().unwrap();
    Some(offset.parse().unwrap())
}

fn error(r: &Reply) -> String {
    r.body["type"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string()
}

#[tokio::test]
async fn post_creates_a_map_then_pages_over_it() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let r = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.clone().expect("NGSILD-EntityMap");
        assert!(map.starts_with("/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:"), "{map}");
        assert_eq!((page(&r), offset(&r, "next"), offset(&r, "prev")), (strings(&["h10", "h60"]), Some(2), None));
        // A hive that matches only now never joins; h20 no longer fits and is removed.
        seed(&f, MEADOW, &[("h05", 99)]).await;
        set_weight(&f, MEADOW, "h20", 1).await;
        let r = post(&f, Some(&map), &format!("{POST}&offset=2"), Some(CTX), query(json!({}))).await;
        assert_eq!((r.status, r.map.as_deref()), (StatusCode::OK, Some(map.as_str())), "{}", r.body);
        assert_eq!((page(&r), offset(&r, "next"), offset(&r, "prev")), (strings(&["h50", "h30"]), None, Some(0)));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h30", "h50", "h60"]));
        // The flag again with the header uses the live map; a lifetime only applies to a new one.
        let again = query(json!({"entityMap": true, "entityMapLifetime": "PT1H"}));
        let r = post(&f, Some(&map), POST, Some(CTX), again).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h60"])));
    })
    .await;
}

#[tokio::test]
async fn a_json_ld_body_context_and_the_link_header_name_the_same_context() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let r = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await;
        let map = r.map.unwrap();
        let inline: serde_json::Map<String, Value> = ["Hive", "weight", "apiary"]
            .iter()
            .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/apiary#{t}"))))
            .collect();
        for (context, status) in [
            (json!(CTX), StatusCode::OK),
            (json!([CTX]), StatusCode::OK),
            (json!([CTX, CORE_CONTEXT_URL]), StatusCode::OK),
            (json!(CTX_COPY), StatusCode::BAD_REQUEST),
            (json!(inline), StatusCode::BAD_REQUEST),
            (json!([CORE_CONTEXT_URL, CTX]), StatusCode::OK),
        ] {
            let r = post_ld(&f, Some(&map), POST, query(json!({"@context": context}))).await;
            assert_eq!(r.status, status, "{context}: {}", r.body);
        }
        // And the other way: a map made from a JSON-LD body, continued with the Link header.
        let r = post_ld(&f, None, POST, query(json!({"entityMap": true, "@context": CTX}))).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        assert_eq!(post(&f, Some(&map), POST, Some(CTX), query(json!({}))).await.status, StatusCode::OK);
        let r = post(&f, Some(&map), POST, Some(CTX_COPY), query(json!({}))).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"));
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5);
    })
    .await;
}

#[tokio::test]
async fn post_continuations_keep_the_creating_filters_and_a_refusal_changes_nothing() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let map = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await.map.unwrap();
        // Accepted: ids, the selector set, paging, the representation.
        let accepted = [
            (POST.to_string(), query(json!({"entities": [{"type": "Hive", "id": urn("h30")}]}))),
            (POST.to_string(), query(json!({"entities": [{"type": "Hive"}, {"type": "Hive", "id": urn("h99")}]}))),
            (POST.to_string(), query(json!({"entities": [{"type": "https://vocab.example.invalid/apiary#Hive"}]}))),
            (format!("{POST}&limit=3&offset=1&options=keyValues"), query(json!({"pick": ["id", "weight"]}))),
            (POST.to_string(), query(json!({"lang": "en", "omit": ["apiary"]}))),
        ];
        for (uri, body) in &accepted {
            let r = post(&f, Some(&map), uri, Some(CTX), body.clone()).await;
            assert_eq!(r.status, StatusCode::OK, "{body}: {}", r.body);
        }
        // h60 and h20 stop fitting: a request that ran would remove them.
        set_weight(&f, MEADOW, "h60", 1).await;
        set_weight(&f, MEADOW, "h20", 1).await;
        let refused = [
            json!({"q": "weight>30"}),
            json!({"q": null}),
            json!({"entities": [{"type": "Hive", "idPattern": "urn:ngsi-ld:Hive:h.*"}]}),
            json!({"entities": [{"type": "Hive"}, {"type": "Apiary"}]}),
            json!({"attrs": ["weight"]}),
            json!({"pick": ["weight"]}),
            json!({"scopeQ": "/Meadow"}),
            json!({"geoQ": {"geometry": "Point", "coordinates": [1, 2], "georel": "near;maxDistance==10"}}),
            json!({"expandValues": "apiary"}),
            json!({"jsonKeys": "apiary"}),
        ];
        for extra in refused {
            let mut body = query(extra.clone());
            body.as_object_mut().unwrap().retain(|_, v| !v.is_null());
            let r = post(&f, Some(&map), &format!("{POST}&offset=0"), Some(CTX), body).await;
            assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{extra}");
            assert!(r.map.is_none(), "{extra}");
        }
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h20", "h30", "h50", "h60"]));
        let r = post(&f, Some(&map), POST, Some(CTX), query(json!({}))).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h50"])));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h30", "h50"]));
    })
    .await;
}

#[tokio::test]
async fn get_and_post_carry_one_operation_so_they_share_maps() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        // Made by GET, continued by POST with the same parameters, and back.
        let (map, _) = first_page(&f, MEADOW).await;
        let r = post(&f, Some(&map), &format!("{POST}&offset=2"), Some(CTX), query(json!({}))).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h20", "h50"])), "{}", r.body);
        let r = send(&f, MEADOW, "GET", &format!("{QUERY}&offset=4"), Some(&map), None).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h30"])));
        // Made by POST, continued by GET.
        let map = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await.map.unwrap();
        let r = send(&f, MEADOW, "GET", &format!("{QUERY}&offset=2"), Some(&map), None).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h20", "h50"])));
        // Made by Create EntityMap, continued by POST; other parameters are refused either way.
        let r = send(&f, MEADOW, "GET", "/ngsi-ld/v1/entityMaps?type=Hive&q=weight%3E25&local=true", None, None).await;
        let made = r.map.unwrap();
        let r = post(&f, Some(&made), POST, Some(CTX), query(json!({}))).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h60"])));
        let r = post(&f, Some(&made), POST, Some(CTX), query(json!({"q": "weight>30"}))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        let other = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E30&local=true&limit=2";
        assert_eq!(send(&f, MEADOW, "GET", other, Some(&map), None).await.status, StatusCode::BAD_REQUEST);
    })
    .await;
}

#[tokio::test]
async fn another_tenant_gets_its_own_map_and_the_first_is_untouched() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        seed(&f, ORCHARD, &[("h70", 90), ("h80", 10)]).await;
        let map = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await.map.unwrap();
        let mode = (Some(map.as_str()), Some(CTX), "application/json");
        let r = send_as(&f, ORCHARD, "POST", POST, mode, Some(query(json!({"q": "weight>99"})))).await;
        // The meadow's map cannot be found from the orchard, so its different q is not compared:
        // a new orchard map is made for this query.
        assert_eq!((r.status, page(&r)), (StatusCode::CREATED, strings(&[])), "{}", r.body);
        assert_ne!(r.map.as_deref(), Some(map.as_str()));
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5);
    })
    .await;
}

#[tokio::test]
async fn what_a_post_over_a_map_cannot_ask_is_refused_not_ignored() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let map = post(&f, None, POST, Some(CTX), query(json!({"entityMap": true}))).await.map.unwrap();
        set_weight(&f, MEADOW, "h60", 1).await;
        let wide = "/ngsi-ld/v1/entityOperations/query?limit=2";
        let unknown = "/ngsi-ld/v1/entityMaps/urn:ngsi-ld:EntityMap:00000000-0000-4000-8000-000000000000";
        let ordering = json!({"ordering": {"orderBy": "id"}});
        let cases: [(&str, Option<&str>, Value, StatusCode, &str); 10] = [
            (POST, None, json!({"entityMap": "yes"}), StatusCode::BAD_REQUEST, "BadRequestData"),
            (POST, None, json!({"entityMap": null}), StatusCode::BAD_REQUEST, "BadRequestData"),
            (POST, None, json!({"entityMapLifetime": "PT1H"}), StatusCode::BAD_REQUEST, "BadRequestData"),
            (POST, Some(&map), json!({"entityMapLifetime": "PT1H"}), StatusCode::BAD_REQUEST, "BadRequestData"),
            (
                POST,
                None,
                json!({"entityMap": true, "entityMapLifetime": 3600}),
                StatusCode::BAD_REQUEST,
                "BadRequestData",
            ),
            (POST, Some("not a uri"), json!({}), StatusCode::BAD_REQUEST, "BadRequestData"),
            (POST, Some(&map), ordering.clone(), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
            (
                "/ngsi-ld/v1/entityOperations/query?local=true&orderBy=id",
                Some(&map),
                json!({}),
                StatusCode::UNPROCESSABLE_ENTITY,
                "OperationNotSupported",
            ),
            // The GET binding's URL flag is not a POST parameter (unchanged).
            (
                "/ngsi-ld/v1/entityOperations/query?local=true&entityMap=true",
                None,
                json!({}),
                StatusCode::UNPROCESSABLE_ENTITY,
                "OperationNotSupported",
            ),
            // A new map needs local scope (clause 5.14.4.4).
            (wide, Some(unknown), json!({}), StatusCode::UNPROCESSABLE_ENTITY, "OperationNotSupported"),
        ];
        for (uri, header, extra, status, kind) in cases {
            let r = post(&f, header, uri, Some(CTX), query(extra.clone())).await;
            assert_eq!((r.status, error(&r).as_str()), (status, kind), "{uri} {header:?} {extra}: {}", r.body);
            assert!(r.map.is_none(), "{uri} {extra}");
        }
        // NGSILD-EntityMap given twice.
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(POST)
            .header("Content-Type", "application/json")
            .header("NGSILD-Tenant", MEADOW)
            .header("NGSILD-EntityMap", map.as_str())
            .header("NGSILD-EntityMap", map.as_str())
            .body(axum::body::Body::from(query(json!({})).to_string()))
            .unwrap();
        let response = tower::ServiceExt::oneshot(f.app.clone(), request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5, "a refused request removes nothing");
        // entityMap false without a header is an ordinary query.
        let r = post(&f, None, POST, Some(CTX), query(json!({"entityMap": false}))).await;
        assert_eq!((r.status, r.map), (StatusCode::OK, None));
    })
    .await;
}

/// A small deterministic generator, so the grid below is reproducible.
fn weights(seed: u64, n: usize) -> Vec<i64> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((x >> 33) % 60) as i64
        })
        .collect()
}

#[tokio::test]
async fn post_and_get_page_alike_over_generated_rosters_and_changes() {
    // So the grid cannot pass vacuously: walks of several pages and removals must occur.
    let (mut longest_walk, mut removals) = (0_usize, 0_usize);
    for sqlite in [false, true] {
        for seed_value in [1_u64, 7, 42] {
            let f = super::entity_map_paging_tests::fixture(sqlite);
            let names: Vec<String> = (0..9).map(|n| format!("g{n:02}")).collect();
            let start = weights(seed_value, names.len());
            let hives: Vec<(&str, i64)> = names.iter().map(String::as_str).zip(start.iter().copied()).collect();
            seed(&f, MEADOW, &hives).await;
            for limit in 1..=3_usize {
                let get_uri = |offset: usize| {
                    format!("/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&local=true&limit={limit}&offset={offset}")
                };
                let post_uri = |offset: usize| {
                    format!("/ngsi-ld/v1/entityOperations/query?local=true&limit={limit}&offset={offset}")
                };
                let r = send(&f, MEADOW, "GET", &format!("{}&entityMap=true", get_uri(0)), None, None).await;
                let get_map = r.map.unwrap();
                let r = post(&f, None, &post_uri(0), Some(CTX), query(json!({"entityMap": true}))).await;
                let post_map = r.map.unwrap();
                // Same generated changes for both maps, then every page in both bindings.
                let changes = weights(seed_value.wrapping_add(limit as u64), names.len());
                for (name, weight) in names.iter().zip(&changes).filter(|(_, w)| **w % 3 == 0) {
                    set_weight(&f, MEADOW, name, *weight).await;
                }
                let before = held(&f, MEADOW, &post_map).await.len();
                let (mut offset, mut pages) = (0, 0);
                loop {
                    pages += 1;
                    let g = send(&f, MEADOW, "GET", &get_uri(offset), Some(&get_map), None).await;
                    let p = post(&f, Some(&post_map), &post_uri(offset), Some(CTX), query(json!({}))).await;
                    let what = format!("sqlite={sqlite} seed={seed_value} limit={limit} offset={offset}");
                    assert_eq!((g.status, p.status), (StatusCode::OK, StatusCode::OK), "{what}");
                    assert_eq!(page(&g), page(&p), "{what}");
                    assert!(page(&p).len() <= limit, "{what}");
                    let more = p.links.iter().any(|l| l.contains("rel=\"next\""));
                    assert_eq!(more, g.links.iter().any(|l| l.contains("rel=\"next\"")), "{what}");
                    if !more {
                        break;
                    }
                    offset += limit;
                }
                let after = held(&f, MEADOW, &post_map).await;
                assert_eq!(held(&f, MEADOW, &get_map).await, after);
                longest_walk = longest_walk.max(pages);
                removals += before - after.len();
                // Restore the starting weights for the next limit.
                for (name, weight) in &hives {
                    set_weight(&f, MEADOW, name, *weight).await;
                }
            }
        }
    }
    assert!(longest_walk >= 3 && removals > 0, "walk {longest_walk}, removals {removals}");
}

/// POST over a map with Accept application/geo+json (Table 6.23.3.1-1: a GeoJSON
/// FeatureCollection, 200 or 201, with the NGSILD-EntityMap header).
async fn post_geo(
    f: &Fixture,
    map: Option<&str>,
    uri: &str,
    body: Value,
) -> (StatusCode, Option<String>, Vec<String>, Value) {
    let link = format!(r#"<{CTX}>; rel="http://www.w3.org/ns/json-ld#context"; type="application/ld+json""#);
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .header("Accept", "application/geo+json")
        .header("Link", link)
        .header("NGSILD-Tenant", MEADOW);
    if let Some(map) = map {
        request = request.header("NGSILD-EntityMap", map);
    }
    let request = request.body(axum::body::Body::from(body.to_string())).unwrap();
    let response = tower::ServiceExt::oneshot(f.app.clone(), request).await.unwrap();
    let status = response.status();
    let all = |name: &str| {
        response.headers().get_all(name).iter().map(|v| v.to_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let (map, links) = (all("NGSILD-EntityMap").into_iter().next(), all("Link"));
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, map, links, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_geojson_page_over_a_map_is_a_feature_collection_with_the_map_location() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        // Two hives get a location; the others are Features without a geometry.
        for (name, x) in [("h10", 1.0), ("h20", 2.0)] {
            let uri = format!("/ngsi-ld/v1/entities/{}/attrs", urn(name));
            let location =
                json!({"location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [x, 48.0]}}});
            assert_eq!(send(&f, MEADOW, "POST", &uri, None, Some(location)).await.status, StatusCode::NO_CONTENT);
        }
        let ids = |body: &Value| -> Vec<String> {
            assert_eq!(body["type"], "FeatureCollection", "{body}");
            body["features"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["id"].as_str().unwrap().rsplit(':').next().unwrap().to_string())
                .collect()
        };
        let (status, map, links, body) = post_geo(&f, None, POST, query(json!({"entityMap": true}))).await;
        assert_eq!((status, ids(&body)), (StatusCode::CREATED, strings(&["h10", "h60"])), "{body}");
        assert_eq!(body["features"][0]["geometry"]["coordinates"], json!([1.0, 48.0]));
        let map = map.expect("NGSILD-EntityMap");
        assert!(
            links.iter().any(|l| l.contains("rel=\"next\"") && l.contains("type=\"application/geo+json\"")),
            "{links:?}"
        );
        let (status, again, _, body) = post_geo(&f, Some(&map), &format!("{POST}&offset=2"), query(json!({}))).await;
        assert_eq!(
            (status, again.as_deref(), ids(&body)),
            (StatusCode::OK, Some(map.as_str()), strings(&["h20", "h50"]))
        );
        assert_eq!(body["features"][0]["geometry"]["coordinates"], json!([2.0, 48.0]));
    })
    .await;
}

/// Clause 5.5.14 exempts "the specification of Entity identifiers" from the parameters a request
/// over a map must keep; Table 5.2.33-1 makes a selector's ids take precedence over its
/// idPattern, so a fresh POST query ignores that pattern. Over a map made by a type-only
/// selector, a selector with ids and a valid idPattern that matches none of them still carries
/// an idPattern the creating request did not have. Whether an idPattern is part of "the
/// specification of Entity identifiers", and whether a pattern the selector ignores is still a
/// parameter, the text does not say, so the binding is kept: BadRequestData, the map untouched.
#[tokio::test]
async fn ids_with_an_ignored_id_pattern_over_a_type_only_map_keep_the_binding() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let type_only = |selector: Value| json!({"type": "Query", "entities": [selector]});
        let disjoint = json!({"type": "Hive", "id": [urn("h30")], "idPattern": "^urn:ngsi-ld:Apiary:.*$"});
        // A fresh POST query: the ids take precedence and the pattern does not narrow them.
        let r = post(&f, None, POST, Some(CTX), type_only(disjoint.clone())).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h30"])), "{}", r.body);
        let mut create = type_only(json!({"type": "Hive"}));
        create["entityMap"] = json!(true);
        let map = post(&f, None, POST, Some(CTX), create).await.map.unwrap();
        let roster = held(&f, MEADOW, &map).await;
        // Control: the identifiers alone are accepted over the map.
        let r = post(&f, Some(&map), POST, Some(CTX), type_only(json!({"type": "Hive", "id": [urn("h30")]}))).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h30"])), "{}", r.body);
        // The holdout's shape: refused before any candidate is checked.
        let r = post(&f, Some(&map), POST, Some(CTX), type_only(disjoint)).await;
        assert_eq!((r.status, error(&r).as_str()), (StatusCode::BAD_REQUEST, "BadRequestData"), "{}", r.body);
        assert!(r.map.is_none());
        assert_eq!(held(&f, MEADOW, &map).await, roster);
    })
    .await;
}
