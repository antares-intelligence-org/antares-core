//! Backend conformance: the same writes against every backend must give the same query pages,
//! counts and census as the memory store, which is the reference implementation.

use super::sqlite::SqliteOptions;
use super::{EntityStore, MemoryStore, SqliteStore};
use crate::model::entity::Expanded;
use crate::model::vocab::*;
use crate::query::geo::{GeoFilter, geometry_from, parse_georel};
use crate::query::q::{QExpr, links_to_any};
use crate::query::{EntityFilter, Selector, TypeExpr};
use serde_json::{Value, json};
use std::path::PathBuf;

/// Small deterministic generator, so failures reproduce without a dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit(&mut self) -> f64 {
        (self.next() % 1_000_000) as f64 / 1_000_000.0
    }
}

fn entity(rng: &mut Rng, i: u64) -> Expanded {
    let types: Vec<&str> = ["A", "B", "C"].into_iter().filter(|_| rng.below(2) == 0).collect();
    let types = if types.is_empty() { vec!["A"] } else { types };
    let mut e = json!({"@id": format!("urn:ngsi-ld:T:{i}"), "@type": types});
    let obj = e.as_object_mut().unwrap();
    for p in ["p1", "p2", "p3", "p4"] {
        if rng.below(3) > 0 {
            obj.insert(
                format!("https://example.org/{p}"),
                json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": rng.below(100)}]}]),
            );
        }
    }
    if rng.below(4) == 0 {
        obj.insert(
            "https://example.org/rel".into(),
            json!([{"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": "urn:x"}]}]),
        );
    }
    if rng.below(5) == 0 {
        obj.insert(CREATED_AT.into(), json!([{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}]));
    }
    if rng.below(10) < 7 {
        let (lon, lat) = (rng.unit() * 10.0, 40.0 + rng.unit() * 10.0);
        obj.insert(
            LOCATION.into(),
            json!([{"@type": [GEOPROPERTY], HAS_VALUE: [{
                "@type": [format!("{GEOJSON}Point")],
                format!("{GEOJSON}coordinates"): [{"@list": [{"@value": lon}, {"@value": lat}]}]
            }]}]),
        );
    }
    e.as_object().cloned().unwrap()
}

/// Writes the same history to a store: creations in two tenants with overlapping ids,
/// replacements that change types, attributes and location, deletions, and re-creations.
fn populate(store: &dyn EntityStore) {
    let mut rng = Rng(0x5eed_1234_abcd);
    for i in 0..400 {
        store.insert_new("", entity(&mut rng, i)).unwrap();
    }
    for i in 0..120 {
        store.insert_new("t2", entity(&mut rng, i * 3)).unwrap();
    }
    store.commit().unwrap();
    assert!(store.insert_new("", entity(&mut rng, 5)).is_err(), "duplicate id accepted");
    for i in (0..400).step_by(7) {
        store.put("", entity(&mut rng, i)).unwrap();
    }
    for i in (0..400).step_by(11) {
        assert!(store.remove("", &format!("urn:ngsi-ld:T:{i}")).unwrap().is_some());
    }
    assert!(store.remove("", "urn:ngsi-ld:T:none").unwrap().is_none());
    for i in (0..400).step_by(33) {
        store.put("", entity(&mut rng, i)).unwrap();
    }
    store.put("", entity(&mut rng, 1000)).unwrap();
    store.commit().unwrap();
}

fn geo(rel: &str, kind: &str, coordinates: Value, property: &str) -> GeoFilter {
    GeoFilter {
        rel: parse_georel(rel).unwrap(),
        geometry: geometry_from(kind, &coordinates).unwrap(),
        property: property.into(),
    }
}

fn types(text: &str) -> Option<TypeExpr> {
    Some(TypeExpr::parse(text).unwrap())
}

fn filters() -> Vec<(&'static str, EntityFilter)> {
    let by = |selectors: Vec<Selector>| EntityFilter { selectors, ..Default::default() };
    let box_polygon = json!([[[2.0, 42.0], [6.0, 42.0], [6.0, 47.0], [2.0, 47.0], [2.0, 42.0]]]);
    let p = |n: &str| format!("https://example.org/{n}");
    vec![
        ("everything", EntityFilter::default()),
        ("type A", by(vec![Selector::new(vec![], None, types("A"))])),
        ("type A or B", by(vec![Selector::new(vec![], None, types("A,B"))])),
        ("type A and B", by(vec![Selector::new(vec![], None, types("A;B"))])),
        ("type (A and B) or C", by(vec![Selector::new(vec![], None, types("(A;B)|C"))])),
        ("unknown type", by(vec![Selector::new(vec![], None, types("Z"))])),
        (
            "ids",
            by(vec![Selector::new(
                ["1", "2", "11", "77", "999", "1000"].iter().map(|i| format!("urn:ngsi-ld:T:{i}")).collect(),
                None,
                None,
            )]),
        ),
        ("idPattern", by(vec![Selector::new(vec![], Some(regex::Regex::new(":1[0-9]$").unwrap()), None)])),
        (
            "two selectors",
            by(vec![
                Selector::new(vec!["urn:ngsi-ld:T:3".into()], None, types("C")),
                Selector::new(vec![], Some(regex::Regex::new("2$").unwrap()), types("B")),
            ]),
        ),
        ("attrs p1", EntityFilter { attrs: Some(vec![p("p1")]), ..Default::default() }),
        ("attrs rel or p4", EntityFilter { attrs: Some(vec![p("rel"), p("p4")]), ..Default::default() }),
        ("attrs createdAt", EntityFilter { attrs: Some(vec![CREATED_AT.into()]), ..Default::default() }),
        (
            "near max",
            EntityFilter {
                geo: Some(geo("near;maxDistance==200000", "Point", json!([5.0, 45.0]), LOCATION)),
                ..Default::default()
            },
        ),
        (
            "near min",
            EntityFilter {
                geo: Some(geo("near;minDistance==300000", "Point", json!([5.0, 45.0]), LOCATION)),
                ..Default::default()
            },
        ),
        (
            "within",
            EntityFilter { geo: Some(geo("within", "Polygon", box_polygon.clone(), LOCATION)), ..Default::default() },
        ),
        (
            "intersects",
            EntityFilter {
                geo: Some(geo("intersects", "Polygon", box_polygon.clone(), LOCATION)),
                ..Default::default()
            },
        ),
        (
            "disjoint",
            EntityFilter { geo: Some(geo("disjoint", "Polygon", box_polygon.clone(), LOCATION)), ..Default::default() },
        ),
        (
            "geo on another property",
            EntityFilter {
                geo: Some(geo("near;maxDistance==200000", "Point", json!([5.0, 45.0]), "https://example.org/p1")),
                ..Default::default()
            },
        ),
        (
            "type, attrs and geo",
            EntityFilter {
                selectors: vec![Selector::new(vec![], None, types("A"))],
                attrs: Some(vec![p("p2")]),
                geo: Some(geo("within", "Polygon", box_polygon, LOCATION)),
                ..Default::default()
            },
        ),
    ]
}

fn ids(page: &super::Page) -> Vec<String> {
    page.entities.iter().map(|e| e["@id"].as_str().unwrap_or_default().to_string()).collect()
}

/// Every filter and page shape gives the same ids, in the same order, as the reference.
fn assert_same(reference: &dyn EntityStore, candidate: &dyn EntityStore) {
    for tenant in ["", "t2", "absent"] {
        for (name, filter) in filters() {
            let exact = reference.query(tenant, &filter, 10_000, 0, true).unwrap().total;
            for (limit, offset, count) in
                [(1000, 0, true), (10, 0, false), (10, 5, true), (7, 30, false), (0, 0, true), (5, 1000, true)]
            {
                let want = reference.query(tenant, &filter, limit, offset, count).unwrap();
                let got = candidate.query(tenant, &filter, limit, offset, count).unwrap();
                let at = format!(
                    "{} tenant {tenant:?}, {name}, limit {limit} offset {offset} count {count}",
                    candidate.label()
                );
                assert_eq!(ids(&got), ids(&want), "{at}");
                if count {
                    assert_eq!(got.total, exact, "{at}");
                } else {
                    let floor = if got.entities.is_empty() { 0 } else { offset + got.entities.len() };
                    assert!(got.total >= floor && got.total <= exact, "{at}: total {} vs exact {exact}", got.total);
                    assert_eq!(got.total > offset + limit, exact > offset + limit, "{at}: next-page signal");
                }
            }
        }
        assert_eq!(candidate.census(tenant).unwrap(), reference.census(tenant).unwrap(), "census, tenant {tenant:?}");
    }
}

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("antares-sqlite-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("antares.db")
}

fn options() -> SqliteOptions {
    SqliteOptions { fsync: false, cache_mib: 4, readers: 2, query_timeout: std::time::Duration::from_secs(30) }
}

#[test]
fn sqlite_matches_memory_store() {
    let reference = MemoryStore::in_memory();
    populate(&reference);
    let path = temp_db("matches");
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    populate(&sqlite);
    assert_same(&reference, &sqlite);

    // The same answers after closing and reopening the file.
    drop(sqlite);
    let reopened = SqliteStore::open(&path, options()).unwrap();
    assert_same(&reference, &reopened);

    // A new entity after reopening still comes last in creation order.
    let mut rng = Rng(42);
    reference.insert_new("", entity(&mut rng, 5000)).unwrap();
    reopened.insert_new("", entity(&mut Rng(42), 5000)).unwrap();
    reopened.commit().unwrap();
    let last = reopened.query("", &EntityFilter::default(), 1000, 0, true).unwrap();
    assert_eq!(ids(&last).last().map(String::as_str), Some("urn:ngsi-ld:T:5000"));
    assert_same(&reference, &reopened);
}

/// A value of one of the kinds `q` compares, from few enough that queries hit.
/// A float whose JSON text often parses back to another float (serde_json reads numbers without
/// `float_roundtrip`), so the body a store keeps can hold another value than the one written.
fn awkward(rng: &mut Rng) -> f64 {
    match rng.below(3) {
        0 => (1 + rng.below(40)) as f64 / 11.0,
        1 => reviewed() * (1 + rng.below(3)) as f64,
        _ => loop {
            let f = f64::from_bits(rng.next());
            if f.is_finite() && (1e-300..1e300).contains(&f.abs()) {
                return f;
            }
        },
    }
}

/// The number of the quality review of `b906ff8` (Q1), parsed from its text exactly as sent.
fn reviewed() -> f64 {
    "56798680755436037e-24".parse().unwrap()
}

/// An entity as a store keeps it: its JSON text, parsed again.
fn as_stored<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    serde_json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
}

fn scalar(rng: &mut Rng) -> Value {
    match rng.below(9) {
        7 => json!(awkward(rng)),
        0 | 1 => json!(rng.below(6)),
        2 => json!(-(rng.below(4) as f64) / 2.0),
        3 => json!(rng.below(2) == 0),
        4 => json!(format!("{}{}", "x".repeat(130), rng.below(3))),
        5 => json!(format!("{}é{}", "x".repeat(119 + rng.below(12) as usize), rng.below(3))),
        6 => {
            json!(format!("2026-01-0{}T00:00:00{}", 1 + rng.below(3), ["Z", "+00:00", ".000Z"][rng.below(3) as usize]))
        }
        _ => json!(["a", "b", "ab", "", "1", "true", "urn:n:1", "\u{e9}"][rng.below(8) as usize]),
    }
}

/// An attribute instance of any kind with such values.
fn instance(rng: &mut Rng) -> Value {
    match rng.below(9) {
        0 => json!({"@type": [RELATIONSHIP], HAS_OBJECT: [{"@id": format!("urn:n:{}", rng.below(4))}]}),
        1 => json!({"@type": [LISTPROPERTY], HAS_VALUE_LIST: [{"@list":
            (0..rng.below(3) * rng.below(90)).map(|i| if rng.below(3) == 0 {
                json!({"@value": scalar(rng)})
            } else {
                // Enough different values that some lists are too long to index one by one.
                json!({"@value": 100 + i})
            }).collect::<Vec<_>>()}]}),
        2 => json!({"@type": [LISTRELATIONSHIP], HAS_OBJECT_LIST: [{"@list": (0..rng.below(4))
            .map(|_| json!({HAS_OBJECT: [{"@id": format!("urn:n:{}", rng.below(4))}]})).collect::<Vec<_>>()}]}),
        3 => {
            json!({"@type": [LANGUAGEPROPERTY], HAS_LANGUAGE_MAP: [{"@value": "a", "@language": "en"}, {"@value": "b", "@language": "fr"}]})
        }
        4 => json!({"@type": [PROPERTY], HAS_VALUE: [{"ex:inner": [{"@value": scalar(rng)}]}]}),
        5 => json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": scalar(rng)}, {"@value": scalar(rng)}]}),
        _ => json!({"@type": [PROPERTY], HAS_VALUE: [{"@value": scalar(rng)}],
            "ex:sub": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": scalar(rng)}]}]}),
    }
}

fn valued(rng: &mut Rng, i: u64) -> Expanded {
    let mut e = json!({"@id": format!("urn:v:{i}"), "@type": [if rng.below(2) == 0 { "A" } else { "B" }],
        CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}]});
    for name in ["ex:p", "ex:q", "ex:r"] {
        if rng.below(4) > 0 {
            e[name] = Value::Array((0..1 + rng.below(2)).map(|_| instance(rng)).collect());
        }
    }
    e.as_object().cloned().unwrap()
}

fn literal(rng: &mut Rng) -> String {
    match scalar(rng) {
        Value::String(s) if s.starts_with("2026") && rng.below(2) == 0 => "2026-01-02T00:00:00Z".into(),
        Value::String(s) if s.starts_with("urn:") && rng.below(2) == 0 => s,
        Value::String(s) => Value::String(s).to_string(),
        // A float as written, or as a store reads it back after one or two writes.
        Value::Number(n) if n.is_f64() => match rng.below(3) {
            0 => n.to_string(),
            1 => as_stored(&n).to_string(),
            _ => as_stored(&as_stored(&n)).to_string(),
        },
        other => other.to_string(),
    }
}

fn term(rng: &mut Rng) -> String {
    let path = ["p", "p", "q", "q", "r", "p.sub", "q[inner]", "createdAt"][rng.below(8) as usize];
    let comparable = |rng: &mut Rng| loop {
        let text = literal(rng);
        if text != "true" && text != "false" && !text.starts_with("urn:") {
            return text;
        }
    };
    match rng.below(10) {
        0..=3 => format!("{path}=={}", literal(rng)),
        4 => format!("{path}!={}", literal(rng)),
        5 => format!("{path}=={}", (0..2 + rng.below(12)).map(|_| comparable(rng)).collect::<Vec<_>>().join(",")),
        6 => format!("{path}=={0}..{1}", rng.below(4), rng.below(6)),
        7 => format!("{path}~=a"),
        8 => path.to_string(),
        _ => format!("{path}{}{}", [">", ">=", "<", "<="][rng.below(4) as usize], comparable(rng)),
    }
}

fn expression(rng: &mut Rng) -> String {
    match rng.below(5) {
        0 => format!("{};{}", term(rng), term(rng)),
        1 => format!("{}|{}", term(rng), term(rng)),
        2 => format!("({}|{});{}", term(rng), term(rng), term(rng)),
        _ => term(rng),
    }
}

fn q_filter(text: &str, types_text: Option<&str>) -> Option<EntityFilter> {
    use crate::query::q;
    let parsed = q::parse(text).ok()?;
    let iris = q::names(&parsed)
        .unwrap()
        .into_iter()
        .map(|n| (n.clone(), if n == "createdAt" { CREATED_AT.to_string() } else { format!("ex:{n}") }))
        .collect();
    Some(EntityFilter {
        selectors: types_text.map(|t| Selector::new(vec![], None, types(t))).into_iter().collect(),
        q: Some(q::compile(&parsed, &iris).ok()?),
        ..Default::default()
    })
}

/// `q`, some of the time combined with Relationship terms already resolved to their targets, of
/// which there may be none.
fn linked(rng: &mut Rng, q: QExpr) -> QExpr {
    let term = |rng: &mut Rng| {
        let targets = (0..rng.below(3)).map(|_| format!("urn:n:{}", rng.below(4))).collect();
        links_to_any(["ex:p", "ex:q", "ex:r"][rng.below(3) as usize].into(), std::sync::Arc::new(targets))
    };
    match rng.below(8) {
        0 => QExpr::And(vec![q, term(rng)]),
        1 => QExpr::And(vec![term(rng), term(rng)]),
        2 => QExpr::Or(vec![q, term(rng)]),
        3 => QExpr::And(vec![QExpr::Or(vec![term(rng), term(rng)]), q]),
        _ => q,
    }
}

/// Every query on values gives exactly the entities the evaluator itself accepts, whatever index
/// served it, after creations, replacements and deletions, and after a reopen.
fn assert_values(store: &dyn EntityStore, truth: &[Expanded], rng: &mut Rng, queries: usize) {
    let mut hits = 0;
    for _ in 0..queries {
        let text = expression(rng);
        let kind = [None, Some("A"), Some("A,B")][rng.below(3) as usize];
        let Some(mut filter) = q_filter(&text, kind) else { continue };
        filter.q = filter.q.map(|q| linked(rng, q));
        let want: Vec<String> =
            truth.iter().filter(|e| filter.matches(e)).map(|e| e["@id"].as_str().unwrap().to_string()).collect();
        hits += usize::from(!want.is_empty());
        let (limit, offset) = [(1000, 0), (10, 0), (7, 5)][rng.below(3) as usize];
        let got = store.query("", &filter, limit, offset, true).unwrap();
        let page: Vec<String> = want.iter().skip(offset).take(limit).cloned().collect();
        assert_eq!((ids(&got), got.total), (page.clone(), want.len()), "{} {text} type {kind:?}", store.label());
        assert_eq!(ids(&store.query("", &filter, limit, offset, false).unwrap()), page, "{} {text}", store.label());
    }
    assert!(hits > queries / 3, "{hits} of {queries} queries matched something");
}

/// Writes, replaces, updates and deletes entities with values of every kind, and returns the
/// entities as the store keeps them (`as_stored`), which the evaluator then reads.
fn populate_values(store: &dyn EntityStore) -> Vec<Expanded> {
    let mut rng = Rng(0x7a1e_5eed);
    let mut truth: Vec<Expanded> = (0..300).map(|i| valued(&mut rng, i)).collect();
    for e in &mut truth {
        store.insert_new("", e.clone()).unwrap();
        store.insert_new("other", valued(&mut rng, 1)).ok();
        *e = as_stored(e);
    }
    store.commit().unwrap();
    for i in (0..300).step_by(3) {
        let e = valued(&mut rng, i as u64);
        store.put("", e.clone()).unwrap();
        truth[i] = as_stored(&e);
    }
    // An update writes back what it read, so a value can change again on the second write.
    for i in (1..300).step_by(4) {
        let id = truth[i]["@id"].as_str().unwrap().to_string();
        let mut e = (*store.get_for_write("", &id).unwrap().unwrap()).clone();
        e.insert("ex:s".into(), json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": i}]}]));
        store.put("", e.clone()).unwrap();
        truth[i] = as_stored(&e);
    }
    for i in (0..300).step_by(10).rev() {
        store.remove("", truth.remove(i)["@id"].as_str().unwrap()).unwrap().unwrap();
    }
    store.commit().unwrap();
    for e in &truth {
        let kept = store.get("", e["@id"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(*kept, *e, "{}: the store keeps the entity's text, parsed again", store.label());
    }
    truth
}

#[test]
fn queries_on_values_match_the_evaluator() {
    let memory = MemoryStore::in_memory();
    let truth = populate_values(&memory);
    assert_values(&memory, &truth, &mut Rng(0xbeef), 1500);
    for e in &truth {
        memory.remove("", e["@id"].as_str().unwrap()).unwrap();
    }
    assert!(memory.indexes_no_value(""));
    let path = temp_db("values");
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    assert_eq!(populate_values(&sqlite), truth);
    assert_values(&sqlite, &truth, &mut Rng(0xcafe), 1500);
    // The index holds what the entities hold and nothing else: what removing them all leaves.
    for e in &truth {
        sqlite.remove("", e["@id"].as_str().unwrap()).unwrap();
    }
    sqlite.remove("other", "urn:v:1").unwrap();
    sqlite.commit().unwrap();
    assert_eq!(value_rows(&path), 0);
}

fn value_rows(path: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.query_row("SELECT COUNT(*) FROM entity_values", [], |r| r.get(0)).unwrap()
}

/// Every row of the value index, in a fixed order.
fn value_index(path: &std::path::Path) -> Vec<(i64, i64, String, i64)> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut rows =
        conn.prepare("SELECT tenant, member, quote(value), seq FROM entity_values ORDER BY 1, 2, 3, 4").unwrap();
    rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect()
}

#[test]
fn a_file_from_before_the_value_index_is_indexed_when_opened() {
    let path = temp_db("values-upgrade");
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    let truth = populate_values(&sqlite);
    drop(sqlite);
    let rows = value_rows(&path);
    assert!(rows > 300);
    let written = value_index(&path);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE entity_values; UPDATE meta SET value = '2' WHERE key = 'schema'").unwrap();
    }
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    // Built from the stored bodies, the index is the one the writes made, row for row.
    assert_eq!(value_index(&path), written);
    assert_values(&sqlite, &truth, &mut Rng(0xf00d), 500);
}

/// Floats whose JSON text does not parse back to themselves: the entity is found by the value it
/// reads back as, after it is written and after an update writes it again, and deleting it
/// leaves no index entry, in both stores.
#[test]
fn a_float_that_changes_when_stored_is_found_by_the_value_it_reads_back() {
    let written = [reviewed(), 1.0 / 11.0, 7.0 / 11.0 * 1e-5, 0.1 + 0.2, 2.0 / 3.0, 1e16 / 3.0];
    assert!(written.iter().any(|f| as_stored(f) != *f), "some of these change when stored");
    let path = temp_db("values-floats");
    let memory = MemoryStore::in_memory();
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    for store in [&memory as &dyn EntityStore, &sqlite] {
        for (i, f) in written.iter().enumerate() {
            let id = format!("urn:f:{i}");
            let e = json!({"@id": id, "@type": ["A"], CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}],
                "ex:p": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": f}]}]});
            store.insert_new("", e.as_object().cloned().unwrap()).unwrap();
            store.commit().unwrap();
            for step in ["written", "updated", "updated again"] {
                if step != "written" {
                    let mut e = (*store.get_for_write("", &id).unwrap().unwrap()).clone();
                    e.insert("ex:note".into(), json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": step}]}]));
                    store.put("", e).unwrap();
                    store.commit().unwrap();
                }
                let back = store.get("", &id).unwrap().unwrap()["ex:p"][0][HAS_VALUE][0]["@value"].clone();
                let v = back.to_string();
                for text in [
                    format!("p=={v}"),
                    format!("p>={v}"),
                    format!("p<={v}"),
                    format!("p=={v}..{v}"),
                    format!("p=={v}|p==5"),
                ] {
                    let filter = q_filter(&text, Some("A")).unwrap_or_else(|| panic!("{text} is not a q"));
                    let found = ids(&store.query("", &filter, 10, 0, true).unwrap());
                    assert_eq!(
                        found,
                        std::slice::from_ref(&id),
                        "{} {step}: {f:e} reads back as {v}; {text}",
                        store.label()
                    );
                }
            }
            store.remove("", &id).unwrap().unwrap();
            store.commit().unwrap();
        }
    }
    assert!(memory.indexes_no_value(""));
    assert_eq!(value_rows(&path), 0, "deleting the entities left index rows");
}

#[test]
fn an_attribute_with_many_values_is_still_found() {
    let entity = |id: &str, p: Value, q: &str| {
        json!({"@id": id, "@type": ["A"], CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}],
            "ex:p": [p], "ex:q": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": q}]}]})
    };
    let list = |values: Vec<Value>| json!({"@type": [LISTPROPERTY], HAS_VALUE_LIST: [{"@list": values}]});
    let mixed = (0..100).flat_map(|i| [json!({"@value": i}), json!({"@value": format!("s{i}")})]).collect();
    let truth: Vec<Expanded> = [
        entity("urn:m:1", list(mixed), "x"),
        entity("urn:m:2", list(vec![json!({"@value": 7}), json!({"@value": "s7"})]), "x"),
        entity("urn:m:3", list(vec![json!({"@value": 500})]), "y"),
    ]
    .into_iter()
    .map(|e| e.as_object().cloned().unwrap())
    .collect();
    let wide = (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let memory = MemoryStore::in_memory();
    let sqlite = SqliteStore::open(&temp_db("values-many"), options()).unwrap();
    for store in [&memory as &dyn EntityStore, &sqlite] {
        truth.iter().for_each(|e| store.insert_new("", e.clone()).unwrap());
        store.commit().unwrap();
        for text in [
            "p==7",
            "p==99",
            r#"p=="s99""#,
            "p>98",
            "p<3",
            "p==2..3",
            r#"p>="s98""#,
            &format!("p=={wide}"),
            r#"p==99;q=="x""#,
            r#"q=="x";p==99"#,
            r#"p==99|q=="y""#,
            "p==500",
        ] {
            let filter = q_filter(text, Some("A")).unwrap();
            let want: Vec<&str> =
                truth.iter().filter(|e| filter.matches(e)).map(|e| e["@id"].as_str().unwrap()).collect();
            let got = store.query("", &filter, 10, 0, true).unwrap();
            assert!(!want.is_empty(), "{text}");
            assert_eq!(
                (ids(&got), got.total),
                (want.iter().map(|s| s.to_string()).collect(), want.len()),
                "{} {text}",
                store.label()
            );
        }
    }
}

#[test]
fn zero_has_one_sign_in_the_index() {
    let memory = MemoryStore::in_memory();
    let sqlite = SqliteStore::open(&temp_db("values-zero"), options()).unwrap();
    for store in [&memory as &dyn EntityStore, &sqlite] {
        for (i, zero) in [json!(0), json!(0.0), json!(-0.0)].into_iter().enumerate() {
            let e = json!({"@id": format!("urn:z:{i}"), "@type": ["A"],
                CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}],
                "ex:p": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": zero}]}]});
            store.insert_new("", e.as_object().cloned().unwrap()).unwrap();
        }
        store.commit().unwrap();
        for text in ["p==0", "p==-0", "p==-0.0", "p<=-0", "p<=-0.0", "p>=-0.0", "p>=0", "p==-1..-0.0", "p==-0.0..1"] {
            let filter = q_filter(text, Some("A")).unwrap_or_else(|| panic!("{text} is not a q"));
            assert_eq!(store.query("", &filter, 10, 0, true).unwrap().total, 3, "{} {text}", store.label());
        }
    }
}

#[test]
fn an_empty_range_matches_nothing() {
    let memory = MemoryStore::in_memory();
    let sqlite = SqliteStore::open(&temp_db("values-empty-range"), options()).unwrap();
    for store in [&memory as &dyn EntityStore, &sqlite] {
        populate_values(store);
        for text in ["p==5..1", r#"p=="z".."a""#, r#"p=="b"..1"#] {
            let Some(filter) = q_filter(text, Some("A")) else { continue };
            assert!(store.query("", &filter, 10, 0, true).unwrap().entities.is_empty(), "{text}");
        }
    }
}

#[test]
fn a_query_on_a_value_reads_only_the_entities_that_have_it() {
    let store = SqliteStore::open(&temp_db("values-plan"), options()).unwrap();
    populate_values(&store);
    let ranges = |n: usize| (0..n).map(|i| format!("p=={i}..{i}")).collect::<Vec<_>>().join("|");
    let list = |n: usize| format!("p=={}", (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(","));
    for (text, indexed) in [
        // Up to 64 ranges and 1,024 bound values a condition is searched on the index; past that
        // it is left to the evaluator rather than built into too large a statement.
        (ranges(32).as_str(), true),
        (ranges(600).as_str(), false),
        (list(500).as_str(), true),
        (list(5_000).as_str(), false),
        (r#"p=="a""#, true),
        ("p==3", true),
        ("p==true", true),
        ("p==urn:n:1", true),
        ("p==1..2", true),
        ("p>2", true),
        (r#"p=="a"|q=="b""#, true),
        (r#"p=="a";q~=b"#, true),
        (r#"p!="a""#, false),
        ("p~=a", false),
        ("p", false),
        (r#"p=="a"|q~=b"#, false),
        ("p.sub==1", false),
    ] {
        let plan = store.explain("", &q_filter(text, Some("A")).unwrap());
        let used = plan.iter().any(|step| step.starts_with("SEARCH entity_values USING PRIMARY KEY"));
        assert_eq!(used, indexed, "{text}:\n  {}", plan.join("\n  "));
    }
}

#[test]
fn tenants_are_isolated() {
    let store = SqliteStore::open(&temp_db("tenants"), options()).unwrap();
    let e = |id: &str, t: &str| json!({"@id": id, "@type": [t]}).as_object().cloned().unwrap();
    store.insert_new("", e("urn:a", "A")).unwrap();
    store.insert_new("x", e("urn:a", "B")).unwrap();
    store.commit().unwrap();
    assert_eq!(store.get("", "urn:a").unwrap().unwrap()["@type"], json!(["A"]));
    assert_eq!(store.get("x", "urn:a").unwrap().unwrap()["@type"], json!(["B"]));
    assert!(store.get("y", "urn:a").unwrap().is_none());
    store.remove("x", "urn:a").unwrap();
    store.commit().unwrap();
    assert!(store.get("x", "urn:a").unwrap().is_none());
    assert!(store.get("", "urn:a").unwrap().is_some());
    assert!(store.census("x").unwrap().types.is_empty());
    assert_eq!(store.census("").unwrap().types["A"].entities, 1);
}

#[test]
fn uncommitted_writes_are_private_and_lost_on_close() {
    let path = temp_db("uncommitted");
    let store = SqliteStore::open(&path, options()).unwrap();
    let e = json!({"@id": "urn:a", "@type": ["A"]}).as_object().cloned().unwrap();
    store.insert_new("", e.clone()).unwrap();
    assert!(store.get("", "urn:a").unwrap().is_none(), "readers see only committed data");
    assert!(store.get_for_write("", "urn:a").unwrap().is_some(), "the writer sees its own writes");
    store.commit().unwrap();
    assert!(store.get("", "urn:a").unwrap().is_some());
    store.put("", json!({"@id": "urn:b", "@type": ["A"]}).as_object().cloned().unwrap()).unwrap();
    drop(store); // closes with the transaction open, as a crash before commit would
    let store = SqliteStore::open(&path, options()).unwrap();
    assert!(store.get("", "urn:a").unwrap().is_some());
    assert!(store.get("", "urn:b").unwrap().is_none());
}

#[test]
fn subscriptions_persist() {
    let path = temp_db("subs");
    let store = SqliteStore::open(&path, options()).unwrap();
    store.sub_put("", "urn:s1", json!({"id": "urn:s1", "q": "a>1"})).unwrap();
    store.sub_put("t", "urn:s1", json!({"id": "urn:s1", "q": "b>1"})).unwrap();
    store.sub_put("", "urn:s2", json!({"id": "urn:s2"})).unwrap();
    store.sub_remove("", "urn:s2").unwrap();
    store.commit().unwrap();
    drop(store);
    let store = SqliteStore::open(&path, options()).unwrap();
    assert_eq!(store.sub_list("").unwrap().len(), 1);
    assert_eq!(store.sub_get("t", "urn:s1").unwrap().unwrap()["q"], json!("b>1"));
    assert!(store.sub_get("", "urn:s2").unwrap().is_none());
}

#[test]
fn sqlite_plans_use_indexes() {
    let store = SqliteStore::open(&temp_db("plans"), options()).unwrap();
    populate(&store);
    // Filters with an indexable restriction must not visit every entity of the tenant (a plain
    // tenant range on entities_by_tenant); id patterns and non-location geo cannot be indexed.
    let unindexed = ["everything", "idPattern", "two selectors", "near min", "disjoint", "geo on another property"];
    for (name, filter) in filters() {
        let plan = store.explain("", &filter);
        let scans = plan.iter().any(|step| step.ends_with("entities_by_tenant (tenant=?)"));
        assert_eq!(scans, unindexed.contains(&name), "{name}:\n  {}", plan.join("\n  "));
    }
}

#[test]
fn sqlite_stops_queries_past_the_time_budget() {
    let path = temp_db("budget");
    let store = SqliteStore::open(&path, options()).unwrap();
    populate(&store);
    drop(store);
    let slow = SqliteOptions { query_timeout: std::time::Duration::ZERO, ..options() };
    let store = SqliteStore::open(&path, slow).unwrap();
    let err = store.query("", &EntityFilter::default(), 100, 0, true).err().expect("query should be stopped");
    assert_eq!(err.kind, crate::error::ErrorKind::TooComplexQuery);
}

fn wal_bytes(path: &std::path::Path) -> u64 {
    std::fs::metadata(format!("{}-wal", path.display())).map(|m| m.len()).unwrap_or(0)
}

/// (busy, frames in the log, frames checkpointed) from a passive checkpoint on a separate
/// connection, as an operator's tool would see it.
fn passive_checkpoint(path: &std::path::Path) -> (i64, i64, i64) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
}

#[test]
fn checkpoints_keep_data_and_a_clean_close_removes_the_log() {
    let path = temp_db("checkpoint");
    let store = SqliteStore::open(&path, options()).unwrap();
    // Text that LZ4 cannot shrink, so the log grows with the data.
    let body = |i: usize| {
        let mut rng = Rng(i as u64 + 1);
        let text: String = (0..250).map(|_| format!("{:x}", rng.next())).collect();
        json!({"@id": format!("urn:ngsi-ld:C:{i}"), "@type": ["C"],
               "https://example.org/note": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": text}]}]})
        .as_object()
        .cloned()
        .unwrap()
    };
    // A reader holding a snapshot keeps the checkpoint from passing it, but must not break it.
    let held = rusqlite::Connection::open(&path).unwrap();
    held.execute_batch("BEGIN; SELECT COUNT(*) FROM entities;").unwrap();
    for i in 0..3000 {
        store.insert_new("", body(i)).unwrap();
        if i % 100 == 99 {
            store.commit().unwrap();
        }
    }
    store.commit().unwrap();
    let pages_in_log = wal_bytes(&path) / 4096;
    assert!(pages_in_log > 1000, "the log should have outgrown the autocheckpoint threshold");
    held.execute_batch("COMMIT").unwrap();
    drop(held);
    // With no reader in the way, an ordinary checkpoint transfers every frame.
    let (busy, log, done) = passive_checkpoint(&path);
    assert_eq!((busy, log), (0, done), "checkpoint incomplete: busy {busy}, {done} of {log} frames");
    assert_eq!(store.query("", &EntityFilter::default(), 10, 0, true).unwrap().total, 3000);

    drop(store); // last connection: SQLite checkpoints and deletes the log
    assert!(!std::path::Path::new(&format!("{}-wal", path.display())).exists(), "log left after a clean close");
    let store = SqliteStore::open(&path, options()).unwrap();
    let all = store.query("", &EntityFilter::default(), 1000, 2500, true).unwrap();
    assert_eq!(all.total, 3000);
    assert_eq!(ids(&all).last().map(String::as_str), Some("urn:ngsi-ld:C:2999"));
    assert_eq!(store.census("").unwrap().types["C"].entities, 3000);
}

#[test]
fn reports_the_linked_sqlite_and_the_settings_it_applied() {
    let flush = SqliteStore::open(&temp_db("details-flush"), options()).unwrap().details();
    assert_eq!(flush["sqliteVersion"], json!(rusqlite::version()));
    assert!(rusqlite::version_number() >= 3_051_003, "linked SQLite predates the WAL-reset fix");
    assert_eq!(flush["effective"]["journalMode"], json!("wal"));
    assert_eq!(flush["effective"]["synchronous"], json!("NORMAL"));
    let fsync = SqliteStore::open(&temp_db("details-fsync"), SqliteOptions { fsync: true, ..options() }).unwrap();
    let fsync = fsync.details();
    assert_eq!(fsync["effective"]["synchronous"], json!("FULL"));
    assert_eq!(fsync["effective"]["fullfsync"], json!(true));
}

/// The memory store rebuilt from its log indexes the bodies it holds, as it did when they were
/// written, so the floats above are still found by the values they read back as.
#[test]
fn a_memory_store_replayed_from_its_log_finds_floats_by_the_values_they_read_back() {
    let path = std::env::temp_dir().join(format!("antares-values-log-{}.jsonl", uuid::Uuid::new_v4()));
    let written = [reviewed(), 1.0 / 11.0, 7.0 / 11.0 * 1e-5, 1e16 / 3.0];
    let mut read_back = Vec::new();
    {
        let store = MemoryStore::open(&path, false).unwrap();
        for (i, f) in written.iter().enumerate() {
            let id = format!("urn:f:{i}");
            let e = json!({"@id": id, "@type": ["A"], CREATED_AT: [{"@type": DATETIME, "@value": "2026-01-01T00:00:00Z"}],
                "ex:p": [{"@type": [PROPERTY], HAS_VALUE: [{"@value": f}]}]});
            store.insert_new("", e.as_object().cloned().unwrap()).unwrap();
            let mut e = (*store.get("", &id).unwrap().unwrap()).clone();
            e.insert("ex:note".into(), json!([{"@type": [PROPERTY], HAS_VALUE: [{"@value": "x"}]}]));
            EntityStore::put(&store, "", e).unwrap();
            store.commit().unwrap();
        }
    }
    let store = MemoryStore::open(&path, false).unwrap();
    for i in 0..written.len() {
        let id = format!("urn:f:{i}");
        let back = store.get("", &id).unwrap().unwrap()["ex:p"][0][HAS_VALUE][0]["@value"].clone();
        read_back.push(back.to_string());
        for text in [format!("p=={back}"), format!("p>={back};p<={back}"), format!("p=={back}..{back}")] {
            let filter = q_filter(&text, Some("A")).unwrap();
            assert_eq!(ids(&store.query("", &filter, 10, 0, true).unwrap()), std::slice::from_ref(&id), "{text}");
        }
        store.remove("", &id).unwrap().unwrap();
    }
    assert!(store.indexes_no_value(""), "{read_back:?}");
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// Valid queries too wide for one SQL statement on the value index: many ranges (SQLite allows
/// 500 SELECTs in a compound one) and long equality lists (it allows 32,766 bound values). The
/// index is left out for them and they are answered by the other indexes and the evaluator, with
/// the same pages and counts as the reference.
#[test]
fn a_query_too_wide_for_the_value_index_is_still_answered() {
    let numbers = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let wide = [
        (0..600).map(|i| format!("p=={i}..{i}")).collect::<Vec<_>>().join("|"),
        (0..600).map(|i| format!(r#"p=="x{i}".."x{i}z""#)).collect::<Vec<_>>().join("|"),
        format!("p=={}", numbers(40_000)),
        format!("p=={};q==1..3", numbers(5_000)),
        (0..300).map(|i| format!("p=={i}|q=={i}|r>={i}")).collect::<Vec<_>>().join("|"),
        format!("(p=={})|(q=={})", numbers(20_000), numbers(20_000)),
    ];
    let memory = MemoryStore::in_memory();
    let truth = populate_values(&memory);
    let path = temp_db("values-wide");
    let sqlite = SqliteStore::open(&path, options()).unwrap();
    assert_eq!(populate_values(&sqlite), truth);
    let mut matched = 0;
    for store in [&memory as &dyn EntityStore, &sqlite] {
        for text in &wide {
            for kind in [None, Some("A")] {
                let filter = q_filter(text, kind).unwrap_or_else(|| panic!("not a q: {}", &text[..60]));
                let want: Vec<String> = truth
                    .iter()
                    .filter(|e| filter.matches(e))
                    .map(|e| e["@id"].as_str().unwrap().to_string())
                    .collect();
                matched += usize::from(!want.is_empty());
                for (limit, offset) in [(1000, 0), (10, 0), (7, 5)] {
                    let got = store.query("", &filter, limit, offset, true).unwrap_or_else(|e| {
                        panic!("{}: {} ({} bytes of q): {e:?}", store.label(), &text[..60], text.len())
                    });
                    let page: Vec<String> = want.iter().skip(offset).take(limit).cloned().collect();
                    assert_eq!((ids(&got), got.total), (page, want.len()), "{} {}", store.label(), &text[..60]);
                }
            }
        }
    }
    assert!(matched >= 8, "{matched} of the wide queries matched something");
}
