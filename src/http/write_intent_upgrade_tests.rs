//! Upgrade, concurrency and misalignment cases for temporal write intent (docs/STORAGE.md,
//! "Write intent"). In-process over HTTP, no socket, private SQLite files, scripted
//! clocks; helpers from `write_intent_tests`. Synthetic wind masts.
//!
//! - Upgrade: a history written with sibling copies (as builds before the ledger wrote it) is kept byte
//!   for byte when the broker continues on the same file recording touched instances only; the
//!   aggregation then mixes both counts. A cross-version variant reads a file written by 389bae7
//!   itself (ignored unless `ANTARES_UPGRADE_FIXTURE` names one, made by contract/ledger/upgrade_generator.rs).
//! - Concurrency: two writes to one entity, the first holding the write gate while the second
//!   waits; the second reads the clock only after the first is done, so gate order, clock order
//!   and history order agree.
//! - Scope: the Scope is recorded when its set of scopes changes, not when it is written, so a
//!   write can record attribute instances and no Scope, or a Scope and no attribute instance.
//! - noOverwrite: the batch and single-entity reports are per attribute or per entity, the history
//!   per instance; these pin where they disagree.

use super::write_intent_tests::*;
use crate::intent::SiblingPolicy;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

async fn evolution(app: &crate::http::App, id: &str, query: &str) -> Value {
    let (status, body) =
        call(app, "GET", &format!("/ngsi-ld/v1/temporal/entities/{id}?options=sysAttrs{query}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn total_count(app: &crate::http::App, id: &str, dataset: Option<&str>) -> Value {
    let uri = format!(
        "/ngsi-ld/v1/temporal/entities/{id}?attrs=windSpeed&options=aggregatedValues&aggrMethods=totalCount\
         &timerel=between&timeAt=2026-06-01T00:00:00Z&endTimeAt=2026-06-02T00:00:00Z"
    );
    let (status, body) = call(app, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let object = list(&body["windSpeed"]).into_iter().find(|o| o.get("datasetId").and_then(Value::as_str) == dataset);
    object.map(|o| o["totalCount"][0][0].clone()).unwrap_or(Value::Null)
}

fn three() -> Value {
    json!([wind(None, 10.0, 6), wind(Some(LIDAR), 7.0, 6), wind(Some(SODAR), 8.0, 6)])
}

// ------------------------------------------------------------------------------- upgrade

/// Writes the pre-upgrade history: create, update lidar (copies default and sodar), delete sodar
/// (copies default and lidar).
async fn write_old_history(app: &crate::http::App, id: &str) {
    create(app, json!({"id": id, "type": "Mast", "windSpeed": three()})).await;
    patch_attrs(app, id, json!({"windSpeed": wind(Some(LIDAR), 9.0, 7)})).await;
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs/windSpeed?datasetId={SODAR}");
    assert_eq!(call(app, "DELETE", &uri, None).await.0, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_history_with_copies_is_kept_as_written_after_the_upgrade() {
    let db = fresh_db();
    let id = mast(20);
    let before = {
        let old = app_at(&db.0, Scripted::new(T).clock(), SiblingPolicy::CopySiblings);
        write_old_history(&old, &id).await;
        let snapshot = evolution(&old, &id, "").await;
        // With copies: default 3 records (create + two copies), lidar 3, sodar 2.
        assert_eq!(records(&old, &id, None, "").await.len(), 3, "{snapshot}");
        assert_eq!(total_count(&old, &id, None).await, json!(3));
        snapshot
    };
    // The broker restarts on the same file recording touched instances only.
    let new = app_at(&db.0, Scripted::new("2026-06-01T13:00:00.000000Z").clock(), SiblingPolicy::TouchedOnly);
    assert_eq!(evolution(&new, &id, "").await, before, "old records unchanged, instanceIds included");
    let old_default = records(&new, &id, None, "").await;
    patch_attrs(&new, &id, json!({"windSpeed": wind(Some(LIDAR), 9.5, 8)})).await;
    // One new record (lidar); the default instance gains nothing; old records stay.
    let after = records(&new, &id, None, "").await;
    assert_eq!(after, old_default, "no copy of the default instance after the upgrade");
    let lidar = records(&new, &id, Some(LIDAR), "").await;
    assert_eq!(lidar.len(), 4);
    for record in list(&before["windSpeed"]) {
        let now = list(&evolution(&new, &id, "").await["windSpeed"]);
        assert!(now.contains(&record), "old record lost: {record}");
    }
    // Aggregation over the cutover mixes both rules: the default count still includes its two
    // pre-upgrade copies and is not recomputed.
    assert_eq!(total_count(&new, &id, None).await, json!(3));
}

/// Cross-version upgrade: a file written by main at 389bae7 (the generator in
/// contract/ledger/upgrade_generator.rs, run in a scratch copy of 389bae7) is opened by this
/// build, and every record the old build served is served unchanged.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ANTARES_UPGRADE_FIXTURE, a SQLite file written by 389bae7"]
async fn a_file_written_by_389bae7_keeps_its_history_after_the_upgrade() {
    let path = std::path::PathBuf::from(std::env::var("ANTARES_UPGRADE_FIXTURE").expect("ANTARES_UPGRADE_FIXTURE"));
    let served: Value = serde_json::from_str(&std::fs::read_to_string(path.with_extension("json")).unwrap()).unwrap();
    // Work on a copy, so the fixture can be reused.
    let db = fresh_db();
    std::fs::copy(&path, &db.0).unwrap();
    let app = app_at(&db.0, Scripted::new("2026-06-01T13:00:00.000000Z").clock(), SiblingPolicy::TouchedOnly);
    let id = served["id"].as_str().unwrap();
    assert_eq!(evolution(&app, id, "").await, served["evolution"], "served unchanged by the new build");
    assert_eq!(total_count(&app, id, None).await, served["defaultTotalCount"]);
    let old_default = records(&app, id, None, "").await;
    patch_attrs(&app, id, json!({"windSpeed": wind(Some(LIDAR), 9.5, 8)})).await;
    assert_eq!(records(&app, id, None, "").await, old_default, "no copy after the upgrade");
    let all = list(&evolution(&app, id, "").await["windSpeed"]);
    assert_eq!(all.len(), list(&served["evolution"]["windSpeed"]).len() + 1, "exactly one new record");
}

// ------------------------------------------------------------------------------- concurrency

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_writes_take_the_gate_read_the_clock_and_record_in_one_order() {
    // Reading k returns 12:00:0k. Reading 2 (the first PATCH) blocks until released, while that
    // PATCH holds the write gate.
    let reads = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (entered_tx, go_rx) = (Mutex::new(entered_tx), Mutex::new(go_rx));
    let counter = reads.clone();
    let clock: crate::state::Clock = Arc::new(move || {
        let k = counter.fetch_add(1, Ordering::SeqCst) + 1;
        if k == 2 {
            entered_tx.lock().unwrap().send(()).unwrap();
            go_rx.lock().unwrap().recv_timeout(Duration::from_secs(10)).expect("released");
        }
        format!("2026-06-01T12:00:{k:02}.000000Z")
    });
    let db = fresh_db();
    let app = app_at(&db.0, clock, crate::intent::SIBLING_POLICY);
    let id = mast(21);
    create(&app, json!({"id": id, "type": "Mast", "windSpeed": wind(None, 10.0, 6)})).await;

    let (a_app, a_id) = (app.clone(), id.clone());
    let first =
        tokio::spawn(async move { patch_attrs(&a_app, &a_id, json!({"windSpeed": wind(None, 11.0, 6)})).await });
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(10)).expect("first write entered"))
        .await
        .unwrap();
    let (b_app, b_id) = (app.clone(), id.clone());
    let second =
        tokio::spawn(async move { patch_attrs(&b_app, &b_id, json!({"windSpeed": wind(None, 12.0, 6)})).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The second write is waiting for the gate and has not read the clock.
    assert_eq!(reads.load(Ordering::SeqCst), 2, "the second write read the clock before taking the gate");
    assert!(!second.is_finished());
    go_tx.send(()).unwrap();
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 3);

    let all = records(&app, &id, None, "").await;
    assert_eq!(values(&all), vec![json!(10.0), json!(11.0), json!(12.0)], "gate order");
    let stamps: Vec<&str> = all.iter().map(|r| r["modifiedAt"].as_str().unwrap()).collect();
    assert_eq!(
        stamps,
        vec!["2026-06-01T12:00:01.000000Z", "2026-06-01T12:00:02.000000Z", "2026-06-01T12:00:03.000000Z"]
    );
    let current = entity(&app, &id).await;
    assert_eq!((&current["windSpeed"]["value"], &current["modifiedAt"]), (&json!(12.0), &json!(stamps[2])));
}

// ------------------------------------------------------------------------------- scope

async fn scope_records(app: &crate::http::App, id: &str) -> Vec<Value> {
    list(&evolution(app, id, "").await["scope"])
}

#[tokio::test(flavor = "multi_thread")]
async fn scope_is_recorded_when_its_set_changes_not_when_it_is_written() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let id = mast(22);
    create(
        &app,
        json!({"id": id, "type": "Mast", "scope": ["/Wind/North", "/Wind/East"], "windSpeed": wind(None, 10.0, 6)}),
    )
    .await;
    assert_eq!(scope_records(&app, &id).await.len(), 1, "creation records the scope");

    // S1. A merge rewriting the same scope and the same wind value: the wind rewrite is a
    // recorded write, the scope rewrite is not.
    let entity_uri = format!("/ngsi-ld/v1/entities/{id}");
    let merge = |body: Value| call(&app, "PATCH", &entity_uri, Some(body));
    let (status, out) = merge(json!({"scope": ["/Wind/North", "/Wind/East"], "windSpeed": wind(None, 10.0, 6)})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    assert_eq!(records(&app, &id, None, "").await.len(), 2, "attribute rewrite recorded");
    assert_eq!(scope_records(&app, &id).await.len(), 1, "scope rewrite not recorded");

    // S2. The same scopes in another order: the entity keeps the new order, nothing is recorded.
    let (status, out) = merge(json!({"scope": ["/Wind/East", "/Wind/North"]})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    assert_eq!(entity(&app, &id).await["scope"], json!(["/Wind/East", "/Wind/North"]));
    assert_eq!(scope_records(&app, &id).await.len(), 1);

    // S3. Append with noOverwrite whose attribute is skipped but whose scope is new: the scope is
    // added (union) and recorded, the attribute is not, and the request reports 207.
    let uri = format!("/ngsi-ld/v1/entities/{id}/attrs?options=noOverwrite");
    let (status, out) =
        call(&app, "POST", &uri, Some(json!({"scope": "/Wind/South", "windSpeed": wind(None, 99.0, 7)}))).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{out}");
    let scopes = scope_records(&app, &id).await;
    assert_eq!(scopes.len(), 2, "{scopes:?}");
    assert_eq!(records(&app, &id, None, "").await.len(), 2, "the skipped attribute gains no record");

    // S4. NGSI-LD Null as the scope in a merge removes it and records a deletion.
    let (status, out) = merge(json!({"scope": "urn:ngsi-ld:null"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let scopes = scope_records(&app, &id).await;
    assert_eq!(scopes.len(), 3, "{scopes:?}");
    assert!(scopes.iter().any(|s| s["value"] == json!("urn:ngsi-ld:null") && s["deletedAt"] == json!(T)), "{scopes:?}");

    // S5. Update Attributes on an entity without a scope ignores a scope in the fragment, and so
    // records none (the attribute is recorded).
    let (status, out) = call(
        &app,
        "PATCH",
        &format!("/ngsi-ld/v1/entities/{id}/attrs"),
        Some(json!({"scope": "/Wind/West", "windSpeed": wind(None, 11.0, 8)})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    assert!(entity(&app, &id).await.get("scope").is_none());
    assert_eq!(scope_records(&app, &id).await.len(), 3);
    assert_eq!(records(&app, &id, None, "").await.len(), 3);
}

// ------------------------------------------------------------------------------- noOverwrite reports

#[tokio::test(flavor = "multi_thread")]
async fn no_overwrite_reports_and_history_disagree_where_pinned() {
    let clock = Scripted::new(T);
    let (app, _db) = app(&clock);
    let (a, b, c) = (mast(23), mast(24), mast(25));
    create(&app, json!({"id": a, "type": "Mast", "windSpeed": wind(None, 10.0, 6)})).await;
    create(&app, json!({"id": b, "type": "Mast", "windSpeed": wind(None, 20.0, 6)})).await;
    let later = "2026-06-01T12:00:09.000000Z";
    clock.next(&[later]);

    // N1. Single entity, POST attrs?options=noOverwrite with one existing and one new instance of
    // one attribute: 207 lists the attribute as updated (its lidar instance was appended) and as
    // not updated (its default instance was skipped); lidar is written and recorded.
    let uri = format!("/ngsi-ld/v1/entities/{a}/attrs?options=noOverwrite");
    let (status, out) =
        call(&app, "POST", &uri, Some(json!({"windSpeed": [wind(None, 99.0, 7), wind(Some(LIDAR), 5.0, 7)]}))).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{out}");
    assert_eq!(out["updated"], json!(["https://vocab.example.invalid/intent#windSpeed"]), "{out}");
    assert_eq!(out["notUpdated"][0]["attributeName"], json!("https://vocab.example.invalid/intent#windSpeed"), "{out}");
    assert!(out["notUpdated"][0]["reason"].as_str().unwrap().ends_with("skipped: the default instance"), "{out}");
    assert_eq!(values(&records(&app, &a, Some(LIDAR), "").await), vec![json!(5.0)], "written and recorded");
    // Policy-dependent: under CopySiblings the skipped default is recorded again as a sibling copy.
    let copies = usize::from(crate::intent::SIBLING_POLICY == SiblingPolicy::CopySiblings);
    assert_eq!(records(&app, &a, None, "").await.len(), 1 + copies, "skipped: no record of its own");

    // N2. Batch update with noOverwrite where every instance of b is skipped: b is listed under
    // errors, no attribute record is added, but the entity's modifiedAt moves to the write time.
    // N3. In the same batch an unknown entity c: listed under errors, nothing written.
    let evolution_before = evolution(&app, &b, "").await;
    let batch = json!([
        {"id": b, "type": "Mast", "windSpeed": wind(None, 21.0, 7)},
        {"id": c, "type": "Mast", "windSpeed": wind(None, 30.0, 7)},
    ]);
    let (status, out) =
        call(&app, "POST", "/ngsi-ld/v1/entityOperations/update?options=noOverwrite", Some(batch)).await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{out}");
    let failed: Vec<&Value> = out["errors"].as_array().unwrap().iter().map(|e| &e["entityId"]).collect();
    assert_eq!(failed, vec![&json!(b), &json!(c)], "{out}");
    assert!(out["errors"][0]["error"]["type"].as_str().unwrap().ends_with("BadRequestData"), "{out}");
    assert!(out["errors"][1]["error"]["type"].as_str().unwrap().ends_with("ResourceNotFound"), "{out}");
    let now_b = entity(&app, &b).await;
    assert_eq!((&now_b["windSpeed"]["value"], &now_b["modifiedAt"]), (&json!(20.0), &json!(later)), "{now_b}");
    let evolution_after = evolution(&app, &b, "").await;
    assert_eq!(evolution_after["windSpeed"], evolution_before["windSpeed"], "no attribute record");
    // The evolution's own modifiedAt moves too: record_history still touches the evolution for an
    // empty ledger (as 389bae7 did for an empty diff).
    assert_eq!(evolution_after["modifiedAt"], json!(later), "{evolution_after}");
    let (status, _) = call(&app, "GET", &format!("/ngsi-ld/v1/entities/{c}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
