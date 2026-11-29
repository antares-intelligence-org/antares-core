//! Requests over an EntityMap keep the @context and the filters of the request that created it
//! (ETSI GS CIM 009 V1.9.1 clauses 5.5.14, 5.5.9.1): Entity identifiers, pagination, the
//! representation and equivalent spellings may change; anything that decides which Entities the
//! map holds may not, and a refused request leaves the map exactly as it was, even when the
//! request's filters would have removed candidates. Synthetic beehives; each test runs on the
//! memory store and on in-process SQLite; no socket is opened and no context is fetched.

use super::entity_map_paging_tests::{
    CTX, CTX_COPY, Fixture, HIVES, MEADOW, QUERY, Reply, first_page, fixture, held, on_both, page, seed, send, send_as,
    set_weight, strings, urn,
};
use crate::ld::CORE_CONTEXT_URL;
use axum::http::StatusCode;
use serde_json::json;

const V18_CORE: &str = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.8.jsonld";
const HIVE_IRI: &str = "https://vocab.example.invalid/apiary%23Hive";

/// A GET over `map` with the @context Link `context`.
async fn over(f: &Fixture, map: &str, uri: &str, context: Option<&str>) -> Reply {
    send_as(f, MEADOW, "GET", uri, (Some(map), context, "application/json"), None).await
}

/// Asserts a refusal naming `member`, with no map location in the response.
fn refused(r: &Reply, member: &str, what: &str) {
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{what}: {}", r.body);
    assert!(r.body["type"].as_str().unwrap_or_default().ends_with("/BadRequestData"), "{what}: {}", r.body);
    let detail = r.body["detail"].as_str().unwrap_or_default();
    assert!(detail.contains(&format!("differs in {member}")), "{what}: {detail}");
    assert!(r.map.is_none(), "{what}");
}

#[tokio::test]
async fn ids_paging_representation_and_equivalent_spellings_may_change() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, _) = first_page(&f, MEADOW).await;
        let accepted = [
            // Another page size and position.
            format!("{QUERY}&limit=3&offset=1"),
            // Entity identifiers (they narrow within the map; entity_map_id_tests.rs).
            format!("{QUERY}&id={},{}&offset=0", urn("h30"), urn("h99")),
            // The type by its full IRI.
            format!("/ngsi-ld/v1/entities?type={HIVE_IRI}&q=weight%3E25&local=true&limit=2"),
            // The map flag and a lifetime, which only a new map would use.
            format!("{QUERY}&entityMap=true&entityMapLifetime=PT1H"),
            // The representation.
            format!("{QUERY}&options=keyValues&pick=id,weight"),
            format!("{QUERY}&format=simplified&lang=en"),
            // local, whose scope the map supersedes.
            "/ngsi-ld/v1/entities?type=Hive&q=weight%3E25&limit=2".to_string(),
        ];
        for uri in &accepted {
            let r = over(&f, &map, uri, Some(CTX)).await;
            assert_eq!((r.status, r.map.as_deref()), (StatusCode::OK, Some(map.as_str())), "{uri}: {}", r.body);
        }
        assert_eq!(held(&f, MEADOW, &map).await.len(), 5);
    })
    .await;
}

#[tokio::test]
async fn other_filters_or_another_context_are_refused_and_leave_the_map_unchanged() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let (map, first) = first_page(&f, MEADOW).await;
        assert_eq!(page(&first), strings(&["h10", "h60"]));
        // h60 and h20 stop fitting: a request that ran would remove them.
        set_weight(&f, MEADOW, "h60", 1).await;
        set_weight(&f, MEADOW, "h20", 1).await;
        let base = "/ngsi-ld/v1/entities?local=true&limit=2&offset=0";
        let filters = [
            (format!("{base}&type=Hive&q=weight%3E30"), "q"),
            (format!("{base}&type=Hive"), "q"),
            (format!("{base}&type=Hive,Apiary&q=weight%3E25"), "type/idPattern"),
            (format!("{base}&type=Hive&idPattern=urn:ngsi-ld:Hive:h.*&q=weight%3E25"), "type/idPattern"),
            (format!("{base}&q=weight%3E25"), "type/idPattern"),
            (format!("{base}&type=Hive&q=weight%3E25&attrs=weight"), "attrs/pick"),
            (format!("{base}&type=Hive&q=weight%3E25&pick=weight"), "attrs/pick"),
            (format!("{base}&type=Hive&q=weight%3E25&scopeQ=/Meadow"), "scopeQ"),
            (
                format!(
                    "{base}&type=Hive&q=weight%3E25&georel=near;maxDistance==10&geometry=Point&coordinates=%5B1,2%5D"
                ),
                "geoQ",
            ),
            (format!("{base}&type=Hive&q=weight%3E25&expandValues=apiary"), "expandValues"),
            (format!("{base}&type=Hive&q=weight%3E25&jsonKeys=apiary"), "jsonKeys"),
        ];
        for (uri, member) in &filters {
            refused(&over(&f, &map, uri, Some(CTX)).await, member, uri);
        }
        // The @context, compared before anything is expanded with it: the same terms under
        // another URL, the core context alone, and another edition's core context.
        let same = format!("{base}&type=Hive&q=weight%3E25");
        for context in [Some(CTX_COPY), None, Some(CORE_CONTEXT_URL), Some(V18_CORE)] {
            refused(&over(&f, &map, &same, context).await, "@context", &format!("{context:?}"));
        }
        // Nothing was checked or removed; the creating parameters still work and now remove.
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h20", "h30", "h50", "h60"]));
        let r = over(&f, &map, &format!("{QUERY}&offset=0"), Some(CTX)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h50"])));
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h30", "h50"]));
    })
    .await;
}

#[tokio::test]
async fn the_current_core_context_is_the_same_named_or_not() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        // Without any user context, by full IRIs only.
        let uri = format!("/ngsi-ld/v1/entities?type={HIVE_IRI}&local=true&limit=2");
        let r =
            send_as(&f, MEADOW, "GET", &format!("{uri}&entityMap=true"), (None, None, "application/json"), None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        let r = over(&f, &map, &uri, Some(CORE_CONTEXT_URL)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h40", "h10"])));
        refused(&over(&f, &map, &uri, Some(V18_CORE)).await, "@context", "v1.8 core");
        refused(&over(&f, &map, &uri, Some(CTX)).await, "@context", "user context");
        assert_eq!(held(&f, MEADOW, &map).await.len(), 6);
    })
    .await;
}

#[tokio::test]
async fn a_map_created_without_a_type_keeps_none() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        // type=* is local scope without a type (clause 4.17).
        let create = "/ngsi-ld/v1/entities?type=*&q=weight%3E25&limit=2&entityMap=true";
        let r = send(&f, MEADOW, "GET", create, None, None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        let r = over(&f, &map, "/ngsi-ld/v1/entities?local=true&q=weight%3E25&limit=2&offset=2", Some(CTX)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h20", "h50"])));
        refused(&over(&f, &map, QUERY, Some(CTX)).await, "type/idPattern", "a type added");
    })
    .await;
}

#[tokio::test]
async fn attributes_compare_as_a_set_and_pick_selects_like_attrs() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        let create = "/ngsi-ld/v1/entities?type=Hive&attrs=weight,apiary&local=true&limit=2&entityMap=true";
        let r = send(&f, MEADOW, "GET", create, None, None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        let continued = "/ngsi-ld/v1/entities?type=Hive&attrs=apiary,weight,weight&local=true&limit=2";
        assert_eq!(over(&f, &map, continued, Some(CTX)).await.status, StatusCode::OK);
        // A pick of the same attributes, its synonym, selects the same Entities.
        let picked = "/ngsi-ld/v1/entities?type=Hive&pick=apiary,weight&local=true&limit=2&options=keyValues";
        assert_eq!(over(&f, &map, picked, Some(CTX)).await.status, StatusCode::OK);
        let fewer = "/ngsi-ld/v1/entities?type=Hive&attrs=weight&local=true&limit=2";
        refused(&over(&f, &map, fewer, Some(CTX)).await, "attrs/pick", "fewer attrs");
        // A map created with a pick of attributes only selects by them from the start, and keeps
        // that selection: a hive without a weight is not in it.
        let unweighed = json!({"id": urn("h00"), "type": "Hive", "apiary": {"type": "Property", "value": "east"}});
        let r = send(&f, MEADOW, "POST", "/ngsi-ld/v1/entities", None, Some(unweighed)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let create = "/ngsi-ld/v1/entities?type=Hive&pick=weight&local=true&limit=2&entityMap=true";
        let map = send(&f, MEADOW, "GET", create, None, None).await.map.unwrap();
        assert_eq!(held(&f, MEADOW, &map).await, strings(&["h10", "h20", "h30", "h40", "h50", "h60"]));
        let same = "/ngsi-ld/v1/entities?type=Hive&attrs=weight&local=true&limit=2";
        assert_eq!(over(&f, &map, same, Some(CTX)).await.status, StatusCode::OK);
        refused(&over(&f, &map, "/ngsi-ld/v1/entities?type=Hive&local=true", Some(CTX)).await, "attrs/pick", "none");
    })
    .await;
}

#[tokio::test]
async fn maps_from_create_entity_map_keep_their_creating_parameters() {
    on_both(async |f| {
        seed(&f, MEADOW, &HIVES).await;
        // GET /entityMaps with the parameters of Query Entities.
        let r = send(&f, MEADOW, "GET", "/ngsi-ld/v1/entityMaps?type=Hive&q=weight%3E25&local=true", None, None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        let r = over(&f, &map, QUERY, Some(CTX)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h60"])));
        let other = "/ngsi-ld/v1/entities?type=Hive&q=weight%3E30&local=true&limit=2";
        refused(&over(&f, &map, other, Some(CTX)).await, "q", "GET-created");
        // POST /entityMaps, application/ld+json with the @context in the body as an array: the
        // same @context as the Link, and two selectors of one type are that type.
        let body = json!({
            "type": "Query",
            "entities": [{"type": "Hive", "id": urn("h20")}, {"type": "Hive", "id": urn("h10")}],
            "q": "weight>25",
            "@context": [CTX],
        });
        let post = (None, None, "application/ld+json");
        let r = send_as(&f, MEADOW, "POST", "/ngsi-ld/v1/entityMaps?local=true", post, Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        let map = r.map.unwrap();
        let r = over(&f, &map, QUERY, Some(CTX)).await;
        assert_eq!((r.status, page(&r)), (StatusCode::OK, strings(&["h10", "h20"])));
        refused(&over(&f, &map, QUERY, Some(CTX_COPY)).await, "@context", "POST-created");
        // The same terms inline are another @context: nothing is fetched to compare them.
        let inline: serde_json::Map<String, serde_json::Value> = ["Hive", "weight", "apiary"]
            .iter()
            .map(|t| (t.to_string(), json!(format!("https://vocab.example.invalid/apiary#{t}"))))
            .collect();
        let body = json!({"type": "Query", "entities": [{"type": "Hive"}], "q": "weight>25", "@context": inline});
        let r = send_as(&f, MEADOW, "POST", "/ngsi-ld/v1/entityMaps?local=true", post, Some(body)).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        refused(&over(&f, &r.map.unwrap(), QUERY, Some(CTX)).await, "@context", "inline");
    })
    .await;
}

#[tokio::test]
async fn a_refused_request_leaves_roster_expiry_and_origin_as_they_were() {
    let f = fixture(false);
    seed(&f, MEADOW, &HIVES).await;
    let (map, _) = first_page(&f, MEADOW).await;
    let before = f.state.entity_maps.get(MEADOW, map.rsplit('/').next().unwrap(), chrono::Utc::now()).unwrap();
    let r = over(&f, &map, "/ngsi-ld/v1/entities?type=Hive&q=weight%3E99&local=true", Some(CTX)).await;
    refused(&r, "q", "q");
    let after = f.state.entity_maps.get(MEADOW, &before.id, chrono::Utc::now()).unwrap();
    assert_eq!(after, before, "roster, expiry and origin unchanged");
}
