//! The SQLite temporal store: instances recorded and returned per attribute, the time bounds of
//! clause 4.11, lastN, the partial-response cap, instance operations, tenants and persistence.

use super::sqlite::SqliteOptions;
use super::{EntityStore, SqliteStore};
use crate::error::{ErrorKind, NgsiError};
use crate::model::entity::Expanded;
use crate::model::vocab::*;
use crate::query::{EntityFilter, Selector, TypeExpr};
use crate::temporal::{InstanceSelection, TimeQuery};
use serde_json::{Value, json};
use std::path::PathBuf;

const SENSOR: &str = "urn:ngsi-ld:Sensor:1";
const SENSOR_TYPE: &str = "https://example.org/Sensor";
const TEMPERATURE: &str = "https://example.org/temperature";
const HUMIDITY: &str = "https://example.org/humidity";
const NOW: &str = "2026-03-02T00:00:00Z";

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antares-temporal-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("antares.db")
}

fn open(path: &std::path::Path) -> SqliteStore {
    let options =
        SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) };
    SqliteStore::open(path, options).unwrap()
}

fn instance(value: f64, observed: &str) -> Value {
    json!({
        "@type": [PROPERTY],
        HAS_VALUE: [{"@value": value}],
        OBSERVED_AT: [{"@type": DATETIME, "@value": observed}],
    })
}

fn record(attr: &str, instances: Vec<Value>) -> Expanded {
    json!({"@id": SENSOR, "@type": [SENSOR_TYPE], attr: instances}).as_object().cloned().unwrap()
}

/// Four temperature readings an hour apart and one humidity reading, committed.
fn sensor(store: &SqliteStore, tenant: &str) {
    let readings = (0..4).map(|h| instance(20.0 + h as f64, &format!("2026-03-01T{:02}:00:00Z", 10 + h))).collect();
    let t = store.temporal().unwrap();
    assert!(
        t.add_instances(tenant, SENSOR, &[SENSOR_TYPE.into()], &record(TEMPERATURE, readings), NOW, false).unwrap()
    );
    let humidity = record(HUMIDITY, vec![instance(40.0, "2026-03-01T10:00:00Z")]);
    assert!(!t.add_instances(tenant, SENSOR, &[SENSOR_TYPE.into()], &humidity, NOW, false).unwrap());
    store.commit().unwrap();
}

fn all() -> InstanceSelection {
    InstanceSelection {
        attrs: None,
        time: None,
        last_n: None,
        max_instances: 1000,
        datasets: None,
        order: Default::default(),
    }
}

fn timed(rel: &str, at: &str, end: Option<&str>) -> InstanceSelection {
    InstanceSelection { time: TimeQuery::from_params(Some(rel), Some(at), end, None).unwrap(), ..all() }
}

fn values(store: &SqliteStore, tenant: &str, selection: &InstanceSelection, attr: &str) -> Vec<f64> {
    let found = store.temporal().unwrap().evolution(tenant, SENSOR, selection).unwrap().expect("evolution");
    found.entity.get(attr).and_then(Value::as_array).map_or_else(Vec::new, |instances| {
        instances.iter().map(|i| i[HAS_VALUE][0]["@value"].as_f64().unwrap()).collect()
    })
}

fn instance_ids(store: &SqliteStore, attr: &str) -> Vec<String> {
    let found = store.temporal().unwrap().evolution("", SENSOR, &all()).unwrap().unwrap();
    found.entity[attr].as_array().unwrap().iter().map(|i| i[INSTANCE_ID][0]["@id"].as_str().unwrap().into()).collect()
}

fn is_not_found(result: Result<(), NgsiError>) -> bool {
    matches!(result, Err(e) if e.kind == ErrorKind::ResourceNotFound)
}

#[test]
fn records_every_instance_in_time_order() {
    let store = open(&temp_db("order"));
    sensor(&store, "");
    assert_eq!(values(&store, "", &all(), TEMPERATURE), vec![20.0, 21.0, 22.0, 23.0]);
    assert_eq!(values(&store, "", &all(), HUMIDITY), vec![40.0]);
    let ids = instance_ids(&store, TEMPERATURE);
    assert_eq!(ids.len(), 4);
    assert!(ids.iter().all(|id| id.starts_with("urn:ngsi-ld:instance:")));
    let only = InstanceSelection { attrs: Some(vec![HUMIDITY.into()]), ..all() };
    let found = store.temporal().unwrap().evolution("", SENSOR, &only).unwrap().unwrap();
    assert!(found.entity.get(TEMPERATURE).is_none(), "attrs selects attributes");
    assert!(store.temporal().unwrap().evolution("", "urn:ngsi-ld:Sensor:404", &all()).unwrap().is_none());
}

#[test]
fn time_bounds_follow_clause_4_11() {
    let store = open(&temp_db("bounds"));
    sensor(&store, "");
    let v = |s: InstanceSelection| values(&store, "", &s, TEMPERATURE);
    assert_eq!(v(timed("before", "2026-03-01T11:00:00Z", None)), vec![20.0], "before excludes timeAt");
    assert_eq!(v(timed("after", "2026-03-01T12:00:00Z", None)), vec![22.0, 23.0], "after includes timeAt");
    assert_eq!(
        v(timed("between", "2026-03-01T11:00:00Z", Some("2026-03-01T13:00:00Z"))),
        vec![21.0, 22.0],
        "between includes timeAt and excludes endTimeAt"
    );
}

#[test]
fn last_n_and_the_instance_cap() {
    let store = open(&temp_db("lastn"));
    sensor(&store, "");
    let t = store.temporal().unwrap();
    let last_two = InstanceSelection { last_n: Some(2), ..all() };
    assert_eq!(values(&store, "", &last_two, TEMPERATURE), vec![22.0, 23.0], "latest two, in ascending order");
    assert!(!t.evolution("", SENSOR, &last_two).unwrap().unwrap().truncated, "lastN asked for exactly this");

    let capped = InstanceSelection { max_instances: 3, ..all() };
    let found = t.evolution("", SENSOR, &capped).unwrap().unwrap();
    assert!(found.truncated, "more instances than the cap is a partial response");
    assert_eq!(values(&store, "", &capped, TEMPERATURE), vec![20.0, 21.0, 22.0]);
    let (lo, hi) = found.span.unwrap();
    assert!(lo < hi, "the span covers the returned instances");

    let lastn_over_cap = InstanceSelection { last_n: Some(10), max_instances: 3, ..all() };
    assert!(t.evolution("", SENSOR, &lastn_over_cap).unwrap().unwrap().truncated);
}

#[test]
fn instance_operations_and_not_found() {
    let store = open(&temp_db("instances"));
    sensor(&store, "");
    let t = store.temporal().unwrap();
    let first = instance_ids(&store, TEMPERATURE)[0].clone();

    t.replace_instance("", SENSOR, TEMPERATURE, &first, instance(19.0, "2026-03-01T10:00:00Z"), NOW).unwrap();
    store.commit().unwrap();
    assert_eq!(values(&store, "", &all(), TEMPERATURE), vec![19.0, 21.0, 22.0, 23.0]);
    assert_eq!(instance_ids(&store, TEMPERATURE)[0], first, "the instanceId is kept");

    t.delete_instance("", SENSOR, TEMPERATURE, &first, NOW).unwrap();
    store.commit().unwrap();
    assert_eq!(values(&store, "", &all(), TEMPERATURE), vec![21.0, 22.0, 23.0]);
    assert!(is_not_found(t.delete_instance("", SENSOR, TEMPERATURE, &first, NOW)), "deleting it again");
    assert!(is_not_found(t.delete_attribute("", SENSOR, "https://example.org/pressure", None, true, NOW)));
    assert!(is_not_found(t.delete_instance("", "urn:ngsi-ld:Sensor:404", TEMPERATURE, &first, NOW)));
    store.commit().unwrap();

    t.delete_attribute("", SENSOR, HUMIDITY, None, true, NOW).unwrap();
    store.commit().unwrap();
    assert!(values(&store, "", &all(), HUMIDITY).is_empty());

    let must_exist = t.add_instances("", "urn:ngsi-ld:Sensor:404", &[], &record(HUMIDITY, vec![]), NOW, true);
    assert!(matches!(must_exist, Err(e) if e.kind == ErrorKind::ResourceNotFound));
    store.commit().unwrap();
}

#[test]
fn deletion_is_marked_and_the_evolution_can_be_removed() {
    let store = open(&temp_db("delete"));
    sensor(&store, "");
    let t = store.temporal().unwrap();
    t.mark_deleted("", SENSOR, "2026-03-03T00:00:00Z").unwrap();
    store.commit().unwrap();
    let found = t.evolution("", SENSOR, &all()).unwrap().unwrap();
    assert_eq!(found.entity[DELETED_AT][0]["@value"], json!("2026-03-03T00:00:00Z"));
    assert!(t.delete_evolution("", SENSOR).unwrap());
    store.commit().unwrap();
    assert!(t.evolution("", SENSOR, &all()).unwrap().is_none());
    assert!(!t.delete_evolution("", SENSOR).unwrap());
}

#[test]
fn queries_select_by_type_and_time_and_page() {
    let store = open(&temp_db("query"));
    sensor(&store, "");
    let t = store.temporal().unwrap();
    let other = json!({"@id": "urn:ngsi-ld:Room:1", "@type": ["https://example.org/Room"],
                       TEMPERATURE: [instance(18.0, "2026-03-01T10:00:00Z")]});
    t.add_instances(
        "",
        "urn:ngsi-ld:Room:1",
        &["https://example.org/Room".into()],
        other.as_object().unwrap(),
        NOW,
        false,
    )
    .unwrap();
    store.commit().unwrap();
    let by_type = |t: &str| EntityFilter {
        selectors: vec![Selector::new(vec![], None, Some(TypeExpr::parse(t).unwrap()))],
        ..Default::default()
    };
    let page = t.query_evolutions("", &by_type(SENSOR_TYPE), &all(), 10, 0, true).unwrap();
    assert_eq!((page.total, page.entities.len()), (1, 1));
    assert_eq!(page.entities[0].entity["@id"], json!(SENSOR));

    let both = by_type(&format!("{SENSOR_TYPE},https://example.org/Room"));
    let first = t.query_evolutions("", &both, &all(), 1, 0, true).unwrap();
    let second = t.query_evolutions("", &both, &all(), 1, 1, true).unwrap();
    assert_eq!(first.total, 2);
    assert_eq!(first.entities[0].entity["@id"], json!(SENSOR), "creation order");
    assert_eq!(second.entities[0].entity["@id"], json!("urn:ngsi-ld:Room:1"));

    // Only evolutions with an instance in the time range are returned.
    let late = timed("after", "2026-03-01T12:00:00Z", None);
    let page = t.query_evolutions("", &both, &late, 10, 0, true).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.entities[0].entity["@id"], json!(SENSOR));
}

#[test]
fn tenants_are_isolated_and_history_persists() {
    let path = temp_db("tenants");
    let store = open(&path);
    sensor(&store, "a");
    assert!(store.temporal().unwrap().evolution("", SENSOR, &all()).unwrap().is_none());
    assert!(store.temporal().unwrap().evolution("b", SENSOR, &all()).unwrap().is_none());
    // An uncommitted write is lost on close, as after a crash before commit.
    let late = record(TEMPERATURE, vec![instance(99.0, "2026-03-01T20:00:00Z")]);
    store.temporal().unwrap().add_instances("a", SENSOR, &[], &late, NOW, true).unwrap();
    drop(store);
    let store = open(&path);
    assert_eq!(values(&store, "a", &all(), TEMPERATURE), vec![20.0, 21.0, 22.0, 23.0]);
}

#[test]
fn a_version_1_file_gains_the_temporal_tables() {
    let path = temp_db("upgrade");
    {
        let store = open(&path);
        let e = json!({"@id": "urn:a", "@type": ["A"]}).as_object().cloned().unwrap();
        store.insert_new("", e).unwrap();
        store.commit().unwrap();
    }
    // Make the file look like one written before the temporal tables existed.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE temporal_instances; DROP TABLE temporal_types; DROP TABLE temporal_entities;
             UPDATE meta SET value = '1' WHERE key = 'schema';",
        )
        .unwrap();
    }
    let store = open(&path);
    assert!(store.get("", "urn:a").unwrap().is_some(), "existing entities are kept");
    sensor(&store, "");
    assert_eq!(values(&store, "", &all(), TEMPERATURE).len(), 4);
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let version: String = conn.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).unwrap();
    assert_eq!(version, "3");
}

/// Observation-vs-entry verification (synthetic healthcare data). A systolic blood pressure is
/// observed on day 5, entered into the broker on day 10, and corrected on day 12. V1.9.1 clause
/// 4.11 lets a temporal query name the Temporal Property it applies to; each of observedAt,
/// createdAt and modifiedAt is queried explicitly and must find the reading only around its own
/// time. This checks that the three clocks are kept apart; it is not an as-of reconstruction
/// (the corrected value replaces the entered one, and no query returns what was known on day 11).
#[test]
fn observation_and_entry_times_are_queried_separately() {
    const OBSERVATION: &str = "urn:ngsi-ld:Observation:synthetic-bp-1";
    const OBSERVATION_TYPE: &str = "https://example.org/Observation";
    const SYSTOLIC: &str = "https://example.org/systolicPressure";
    const DAY5: &str = "2026-03-05T08:30:00Z";
    const DAY10: &str = "2026-03-10T16:00:00Z";
    const DAY12: &str = "2026-03-12T09:00:00Z";
    let day = |d: u32| format!("2026-03-{d:02}T00:00:00Z");

    let store = open(&temp_db("observation-entry"));
    let t = store.temporal().unwrap();
    let entered = json!({"@id": OBSERVATION, "@type": [OBSERVATION_TYPE], SYSTOLIC: [instance(142.0, DAY5)]});
    t.add_instances("", OBSERVATION, &[OBSERVATION_TYPE.into()], entered.as_object().unwrap(), DAY10, false).unwrap();
    store.commit().unwrap();

    let found = |property: &str, from: u32, to: u32| -> Vec<f64> {
        let time = TimeQuery::from_params(Some("between"), Some(&day(from)), Some(&day(to)), Some(property)).unwrap();
        let selection = InstanceSelection { time, ..all() };
        t.evolution("", OBSERVATION, &selection)
            .unwrap()
            .and_then(|e| e.entity.get(SYSTOLIC).and_then(Value::as_array).cloned())
            .map_or_else(Vec::new, |items| items.iter().map(|i| i[HAS_VALUE][0]["@value"].as_f64().unwrap()).collect())
    };

    assert_eq!(found("observedAt", 5, 6), vec![142.0], "observed on day 5");
    assert!(found("observedAt", 10, 11).is_empty(), "not observed on day 10");
    assert_eq!(found("createdAt", 10, 11), vec![142.0], "entered on day 10");
    assert!(found("createdAt", 5, 6).is_empty(), "not entered on day 5");
    assert_eq!(found("modifiedAt", 10, 11), vec![142.0], "unmodified since entry");

    let instance_id = {
        let all_instances = t.evolution("", OBSERVATION, &all()).unwrap().unwrap();
        all_instances.entity[SYSTOLIC][0][INSTANCE_ID][0]["@id"].as_str().unwrap().to_string()
    };
    t.replace_instance("", OBSERVATION, SYSTOLIC, &instance_id, instance(138.0, DAY5), DAY12).unwrap();
    store.commit().unwrap();

    assert_eq!(found("observedAt", 5, 6), vec![138.0], "the correction keeps the observation time");
    assert_eq!(found("createdAt", 10, 11), vec![138.0], "and the entry time");
    assert_eq!(found("modifiedAt", 12, 13), vec![138.0], "modified on day 12");
    assert!(found("modifiedAt", 10, 11).is_empty(), "no longer last modified on day 10");
}
