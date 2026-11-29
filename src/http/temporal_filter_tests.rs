//! q and geo-queries in Query Temporal Evolution of Entities (clause 5.7.4.4): checked against
//! the attribute instances within the temporal query interval. Synthetic monitors only.

use crate::config::Limits;
use crate::ld::Ld;
use crate::state::AppState;
use crate::store::{SqliteStore, sqlite::SqliteOptions};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

struct TempDb(std::path::PathBuf);

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}

async fn app() -> (crate::http::App, TempDb) {
    let path = std::env::temp_dir().join(format!("antares-tfilter-{}.db", uuid::Uuid::new_v4()));
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    let store = Arc::new(SqliteStore::open(&path, options).unwrap());
    let ld = Ld::new(false, std::time::Duration::from_secs(1), 2).unwrap();
    let app = crate::http::app(AppState::new(ld, store, "http://localhost".into(), Limits::default(), false));
    let reading = |v: u32, at: &str| json!({"type": "Property", "value": v, "observedAt": at});
    let place = |x: f64, at: &str| json!({"type": "GeoProperty", "value": {"type": "Point", "coordinates": [x, 48.0]}, "observedAt": at});
    // Monitor 1 ran high in January only; monitor 2 in February only.
    for (n, jan, feb, x_jan, x_feb) in [(1, 150, 120, 2.0, 2.0), (2, 120, 150, 2.0, 9.0)] {
        let monitor = json!({"id": format!("urn:ngsi-ld:Monitor:{n}"), "type": "Monitor",
            "systolic": [reading(jan, "2026-01-10T08:00:00Z"), reading(feb, "2026-02-10T08:00:00Z")],
            "location": [place(x_jan, "2026-01-10T08:00:00Z"), place(x_feb, "2026-02-10T08:00:00Z")]});
        let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(monitor)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    (app, TempDb(path))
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

async fn ids(app: &crate::http::App, query: &str) -> Vec<String> {
    let uri = format!("/ngsi-ld/v1/temporal/entities?type=Monitor&{query}");
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{query}: {body}");
    body.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
}

const JANUARY: &str = "timerel=between&timeAt=2026-01-01T00:00:00Z&endTimeAt=2026-02-01T00:00:00Z";
const ALWAYS: &str = "timerel=after&timeAt=2025-01-01T00:00:00Z";

#[tokio::test(flavor = "multi_thread")]
async fn q_is_checked_against_the_instances_in_the_interval() {
    let (app, _db) = app().await;
    assert_eq!(
        ids(&app, &format!("q=systolic%3E140&{ALWAYS}")).await,
        ["urn:ngsi-ld:Monitor:1", "urn:ngsi-ld:Monitor:2"]
    );
    assert_eq!(ids(&app, &format!("q=systolic%3E140&{JANUARY}")).await, ["urn:ngsi-ld:Monitor:1"]);
    assert!(ids(&app, &format!("q=systolic%3E200&{ALWAYS}")).await.is_empty());
    // The matching entity comes back with its whole evolution in the interval.
    let (_, body) = call(
        &app,
        "GET",
        &format!("/ngsi-ld/v1/temporal/entities?type=Monitor&q=systolic%3E140&{ALWAYS}&count=true&limit=1&offset=1"),
        None,
    )
    .await;
    assert_eq!(body[0]["id"], "urn:ngsi-ld:Monitor:2");
    assert_eq!(body[0]["systolic"].as_array().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn geo_queries_use_the_geoproperty_instances_in_the_interval() {
    let (app, _db) = app().await;
    let near = "georel=near%3BmaxDistance%3D%3D1000&geometry=Point&coordinates=%5B9.0%2C48.0%5D";
    assert_eq!(ids(&app, &format!("{near}&{ALWAYS}")).await, ["urn:ngsi-ld:Monitor:2"]);
    assert!(ids(&app, &format!("{near}&{JANUARY}")).await.is_empty());
    let (status, body) = call(
        &app,
        "POST",
        "/ngsi-ld/v1/temporal/entityOperations/query",
        Some(json!({"type": "Query", "q": "systolic>140",
            "temporalQ": {"timerel": "between", "timeAt": "2026-02-01T00:00:00Z", "endTimeAt": "2026-03-01T00:00:00Z"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["id"], "urn:ngsi-ld:Monitor:2");
}

fn keys(entity: &Value) -> Vec<String> {
    let mut keys: Vec<String> = entity.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[tokio::test(flavor = "multi_thread")]
async fn pick_and_omit_project_the_temporal_representation() {
    let (app, _db) = app().await;
    let one = "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Monitor:1";
    let (status, body) = call(&app, "GET", &format!("{one}?pick=systolic"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(keys(&body), ["systolic"]);
    assert_eq!(body["systolic"].as_array().unwrap().len(), 2, "every instance of a picked attribute");
    let (_, body) = call(&app, "GET", &format!("{one}?pick=id,systolic"), None).await;
    assert_eq!(keys(&body), ["id", "systolic"]);
    let (_, body) = call(&app, "GET", &format!("{one}?omit=type,systolic"), None).await;
    assert_eq!(keys(&body), ["id", "location"]);
    // Nothing left: ResourceNotFound (clause 5.7.3.4).
    assert_eq!(call(&app, "GET", &format!("{one}?pick=unknown"), None).await.0, StatusCode::NOT_FOUND);
    let all = format!("{one}?omit=id,type,systolic,location");
    assert_eq!(call(&app, "GET", &all, None).await.0, StatusCode::NOT_FOUND);
    // attrs with pick or omit, and a member both picked and omitted, are BadRequestData.
    for bad in ["pick=systolic&attrs=systolic", "omit=systolic&attrs=systolic", "pick=id&omit=id"] {
        assert_eq!(call(&app, "GET", &format!("{one}?{bad}"), None).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    // The query and its POST form project each entity.
    let (status, body) =
        call(&app, "GET", &format!("/ngsi-ld/v1/temporal/entities?type=Monitor&{ALWAYS}&omit=location"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.as_array().unwrap().iter().all(|e| keys(e) == ["id", "systolic", "type"]), "{body}");
    let query = json!({"type": "Query", "entities": [{"type": "Monitor"}], "pick": ["id", "location"],
        "temporalQ": {"timerel": "after", "timeAt": "2025-01-01T00:00:00Z"}});
    let (status, body) = call(&app, "POST", "/ngsi-ld/v1/temporal/entityOperations/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.as_array().unwrap().iter().all(|e| keys(e) == ["id", "location"]), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn temporal_entities_are_ordered_by_id_only() {
    let (app, _db) = app().await;
    let one_two = ["urn:ngsi-ld:Monitor:1", "urn:ngsi-ld:Monitor:2"];
    assert_eq!(ids(&app, &format!("{ALWAYS}&orderBy=id")).await, one_two);
    assert_eq!(ids(&app, &format!("{ALWAYS}&orderBy=id;asc")).await, one_two);
    assert_eq!(
        ids(&app, &format!("{ALWAYS}&orderBy=id;desc")).await,
        ["urn:ngsi-ld:Monitor:2", "urn:ngsi-ld:Monitor:1"]
    );
    // The order holds across pages, and with a values filter.
    assert_eq!(ids(&app, &format!("{ALWAYS}&orderBy=id;desc&limit=1")).await, ["urn:ngsi-ld:Monitor:2"]);
    assert_eq!(
        ids(&app, &format!("q=systolic%3E140&{ALWAYS}&orderBy=id;desc")).await,
        ["urn:ngsi-ld:Monitor:2", "urn:ngsi-ld:Monitor:1"]
    );
    // Table 6.18.3.2-1 orders temporal entities by id only.
    for bad in ["orderBy=systolic", "orderBy=id;dist-asc", "orderBy=createdAt"] {
        let uri = format!("/ngsi-ld/v1/temporal/entities?type=Monitor&{ALWAYS}&{bad}");
        assert_eq!(call(&app, "GET", &uri, None).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lang_filters_each_instance_of_a_language_property() {
    let (app, _db) = app().await;
    let label = |fr: &str, en: &str, at: &str| json!({"type": "LanguageProperty", "languageMap": {"fr": fr, "en": en}, "observedAt": at});
    let ward = json!({"id": "urn:ngsi-ld:Ward:w1", "type": "Ward", "label": [
        label("Cardiologie", "Cardiology", "2026-01-10T08:00:00Z"),
        label("Soins intensifs", "Intensive care", "2026-02-10T08:00:00Z")]});
    assert_eq!(call(&app, "POST", "/ngsi-ld/v1/temporal/entities", Some(ward)).await.0, StatusCode::CREATED);
    let (status, body) = call(&app, "GET", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Ward:w1?lang=fr", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let values: Vec<&Value> = body["label"].as_array().unwrap().iter().map(|i| &i["value"]).collect();
    assert_eq!(values, [&json!("Cardiologie"), &json!("Soins intensifs")], "{body}");
    assert!(body["label"].as_array().unwrap().iter().all(|i| i["lang"] == "fr" && i.get("languageMap").is_none()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_aggregated_representation() {
    let (app, _db) = app().await;
    let one = "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Monitor:1";
    let uri =
        format!("{one}?options=aggregatedValues&aggrMethods=max,totalCount&aggrPeriodDuration=P30D&attrs=systolic");
    let (status, body) = call(&app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Two readings a month apart: two 30-day periods from the first one.
    assert_eq!(
        body["systolic"],
        json!({"type": "Property",
            "max": [[150.0, "2026-01-10T08:00:00Z", "2026-02-09T08:00:00Z"], [120.0, "2026-02-09T08:00:00Z", "2026-03-11T08:00:00Z"]],
            "totalCount": [[1, "2026-01-10T08:00:00Z", "2026-02-09T08:00:00Z"], [1, "2026-02-09T08:00:00Z", "2026-03-11T08:00:00Z"]]})
    );
    // The default duration spans the queried range; the query aggregates each entity.
    let uri = format!(
        "/ngsi-ld/v1/temporal/entities?type=Monitor&{JANUARY}&format=aggregatedValues&aggrMethods=avg&attrs=systolic"
    );
    let (status, body) = call(&app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["systolic"]["avg"], json!([[150.0, "2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z"]]));
    let query = json!({"type": "Query", "entities": [{"type": "Monitor"}], "attrs": ["systolic"],
        "temporalQ": {"timerel": "after", "timeAt": "2026-01-01T00:00:00Z", "aggrMethods": ["min"], "aggrPeriodDuration": "P1Y"}});
    let uri = "/ngsi-ld/v1/temporal/entityOperations/query?options=aggregatedValues";
    let (status, body) = call(&app, "POST", uri, Some(query)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[1]["systolic"]["min"][0][0], json!(120.0), "{body}");
    // aggrMethods is mandatory with aggregatedValues, and ignored without it (format wins over options).
    assert_eq!(call(&app, "GET", &format!("{one}?options=aggregatedValues"), None).await.0, StatusCode::BAD_REQUEST);
    let bad = format!("{one}?options=aggregatedValues&aggrMethods=median");
    assert_eq!(call(&app, "GET", &bad, None).await.0, StatusCode::BAD_REQUEST);
    let bad = format!("{one}?options=aggregatedValues&aggrMethods=avg&aggrPeriodDuration=1H");
    assert_eq!(call(&app, "GET", &bad, None).await.0, StatusCode::BAD_REQUEST);
    let uri = format!("{one}?format=temporalValues&options=aggregatedValues&aggrMethods=sum&attrs=systolic");
    let (status, body) = call(&app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["systolic"].get("values").is_some(), "{body}");
}

/// An empty attribute segment (`/attrs//{instanceId}`) is the attribute-instance resource
/// (clause 6.22) with no attribute name, which clauses 5.6.14.4 and 5.6.15.4 answer with
/// BadRequestData. RFC 3986 (clauses 3.3, 6.2.2) keeps the empty segment, so the path is not
/// the attribute resource `/attrs/{attrId}`, which has no PATCH (405, clause 6.3.2). This is
/// the 016_02_06 reading in docs/CONFORMANCE.md.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_attribute_segment_is_an_absent_attribute_name() {
    let (app, _db) = app().await;
    let (_, monitor) =
        call(&app, "GET", "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Monitor:1?options=sysAttrs", None).await;
    let instance = monitor["systolic"][0]["instanceId"].as_str().unwrap().to_string();
    let base = "/ngsi-ld/v1/temporal/entities/urn:ngsi-ld:Monitor:1/attrs";
    let fix = json!({"systolic": [{"type": "Property", "value": 151, "observedAt": "2026-01-10T08:00:00Z"}]});
    for method in ["PATCH", "DELETE"] {
        let body = (method == "PATCH").then(|| fix.clone());
        let (status, problem) = call(&app, method, &format!("{base}//{instance}"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method}: {problem}");
        assert_eq!(problem["type"], "https://uri.etsi.org/ngsi-ld/errors/BadRequestData");
    }
    // The collapsed path is another resource, the temporal attribute, which has no PATCH.
    let (status, _) = call(&app, "PATCH", &format!("{base}/{instance}"), Some(fix.clone())).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    // Control: with the attribute name the instance is modified.
    let (status, body) = call(&app, "PATCH", &format!("{base}/systolic/{instance}"), Some(fix)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entity_selector_id_may_be_an_array_of_uris() {
    let (app, _db) = app().await;
    let uri = "/ngsi-ld/v1/temporal/entityOperations/query";
    let query = |id: Value| {
        json!({"type": "Query", "entities": [{"type": "Monitor", "id": id}],
        "temporalQ": {"timerel": "after", "timeAt": "2025-01-01T00:00:00Z"}})
    };
    let found = |body: &Value| {
        body.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    // Table 5.2.33-1: "String or String[]"; the array was dropped before, selecting every Monitor.
    let (status, body) = call(&app, "POST", uri, Some(query(json!(["urn:ngsi-ld:Monitor:2"])))).await;
    assert_eq!((status, found(&body)), (StatusCode::OK, vec!["urn:ngsi-ld:Monitor:2".to_string()]), "{body}");
    let both = json!(["urn:ngsi-ld:Monitor:1", "urn:ngsi-ld:Monitor:2"]);
    assert_eq!(found(&call(&app, "POST", uri, Some(query(both))).await.1).len(), 2);
    for id in [json!(5), json!([]), json!(["urn:ngsi-ld:Monitor:1", 5])] {
        assert_eq!(call(&app, "POST", uri, Some(query(id.clone()))).await.0, StatusCode::BAD_REQUEST, "{id}");
    }
}
