//! EntityMaps (ETSI GS CIM 009 V1.9.1 clauses 4.3.6.7, 4.5.25, 5.2.39 and 5.14), local scope only.
//!
//! An EntityMap fixes the Entities a sequence of requests considers. Antares Core creates one only
//! for a request limited to local scope (clause 5.14.4.4, the "Otherwise" branch), so every Entity
//! in it is held locally and `linkedMaps` is empty: a map is never presented as complete when
//! Context Sources or split Entities could contribute to it. Maps are held in memory, per tenant,
//! until their `expiresAt`, when they "can no longer be used" (clause 4.5.25) and are no longer
//! known. A map is never dropped before its `expiresAt` to make room: a tenant that holds the
//! maximum number of live maps is refused a new one (Conflict) until one expires or is deleted.
//! The process holds at most ANTARES_ENTITY_MAPS_TOTAL_MAX live maps across tenants, refused the
//! same way. Every access first removes the expired maps of every tenant, found in an index ordered
//! by expiry, so a tenant that is never addressed again does not keep them (docs/COMPATIBILITY.md
//! lists the readings and implementation choices). Maps do not survive a restart.

use crate::error::{ErrorKind, NgsiError, NgsiResult};
use chrono::{DateTime, Months, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::Duration;

/// The value listed for an Entity held locally (Table 5.2.39-2: "@none" refers to an Entity held
/// locally).
pub const LOCAL: &str = "@none";

/// One EntityMap: its id, when it expires, the ids of the local Entities it holds, in the order
/// the store returned them, and the @context and filters of the request that created it.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub id: String,
    pub expires_at: DateTime<Utc>,
    pub entities: Vec<String>,
    pub origin: crate::entity_map_origin::Origin,
}

/// The EntityMaps of every tenant: the maps themselves, and an index of every held map ordered
/// by expiry, so that expired maps of any tenant are found from the front of the index without a
/// scan. The index holds exactly one entry per held map.
#[derive(Default)]
struct Inner {
    tenants: HashMap<String, HashMap<String, Held>>,
    by_expiry: BTreeSet<(DateTime<Utc>, String, String)>,
}

impl Inner {
    /// Removes every map whose `expiresAt` is not after `now`, in any tenant.
    fn reclaim(&mut self, now: DateTime<Utc>) {
        while let Some((at, _, _)) = self.by_expiry.first() {
            if *at > now {
                break;
            }
            let Some((_, tenant, id)) = self.by_expiry.pop_first() else { break };
            if let Some(maps) = self.tenants.get_mut(&tenant) {
                maps.remove(&id);
                if maps.is_empty() {
                    self.tenants.remove(&tenant);
                }
            }
        }
    }

    fn held(&self) -> usize {
        self.by_expiry.len()
    }
}

/// The EntityMaps of the process, with a limit per tenant and a ceiling across tenants.
pub struct EntityMaps {
    inner: Mutex<Inner>,
    per_tenant: usize,
    total: usize,
}

impl EntityMaps {
    pub fn new(per_tenant: usize, total: usize) -> Self {
        Self { inner: Mutex::new(Inner::default()), per_tenant: per_tenant.max(1), total: total.max(1) }
    }

    /// Runs `f` after removing the expired maps of every tenant.
    fn with<T>(&self, now: DateTime<Utc>, f: impl FnOnce(&mut Inner) -> T) -> T {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.reclaim(now);
        f(&mut inner)
    }

    /// Conflict when the tenant, or the process, holds the maximum number of live maps (expired
    /// ones are removed first). Checked before a new map's Entities are selected, and again when
    /// it is stored.
    pub fn admit(&self, tenant: &str, now: DateTime<Utc>) -> NgsiResult<()> {
        self.with(now, |inner| self.room(inner, tenant))
    }

    /// Stores a new map, or refuses it with Conflict when its tenant or the process holds the
    /// maximum number of live maps. No live map is dropped to make room: its client relies on its
    /// `expiresAt`.
    pub fn insert(&self, tenant: &str, held: Held, now: DateTime<Utc>) -> NgsiResult<()> {
        self.with(now, |inner| {
            self.room(inner, tenant)?;
            inner.by_expiry.insert((held.expires_at, tenant.to_string(), held.id.clone()));
            if let Some(old) = inner.tenants.entry(tenant.to_string()).or_default().insert(held.id.clone(), held) {
                // Ids are fresh UUIDs; should one repeat, the index keeps one entry per map.
                inner.by_expiry.remove(&(old.expires_at, tenant.to_string(), old.id));
            }
            Ok(())
        })
    }

    /// The tenant's limit first (its diagnostic names only its own maps), then the process
    /// ceiling (its diagnostic names nothing about any tenant).
    fn room(&self, inner: &Inner, tenant: &str) -> NgsiResult<()> {
        if let Some(maps) = inner.tenants.get(tenant).filter(|m| m.len() >= self.per_tenant) {
            let soonest = maps.values().map(|m| m.expires_at).min().map(format).unwrap_or_default();
            return Err(NgsiError::new(
                ErrorKind::Conflict,
                format!(
                    "the tenant holds {} live EntityMaps (ANTARES_ENTITY_MAPS_MAX); delete one or retry after the \
                     first expires at {soonest}",
                    self.per_tenant
                ),
            ));
        }
        if inner.held() >= self.total {
            tracing::warn!(held = inner.held(), ceiling = self.total, "EntityMap refused: process ceiling reached");
            return Err(NgsiError::new(
                ErrorKind::Conflict,
                "the broker holds its maximum number of live EntityMaps (ANTARES_ENTITY_MAPS_TOTAL_MAX); retry later",
            ));
        }
        Ok(())
    }

    /// Maps held across all tenants, and entries in the expiry index (for tests).
    #[cfg(test)]
    pub fn held(&self) -> (usize, usize) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (inner.tenants.values().map(HashMap::len).sum(), inner.held())
    }

    pub fn get(&self, tenant: &str, id: &str, now: DateTime<Utc>) -> Option<Held> {
        self.with(now, |inner| inner.tenants.get(tenant).and_then(|maps| maps.get(id)).cloned())
    }

    /// Removes the listed Entities from a held map, keeping the order of the others (clause
    /// 5.5.9.3: Entities that no longer fit the query are removed during pagination). Nothing is
    /// ever added: the map's Entities are fixed when it is created. False when the map is not
    /// known (any more).
    pub fn drop_entities(&self, tenant: &str, id: &str, gone: &[String], now: DateTime<Utc>) -> bool {
        self.with(now, |inner| {
            let Some(held) = inner.tenants.get_mut(tenant).and_then(|maps| maps.get_mut(id)) else { return false };
            if !gone.is_empty() {
                let gone: std::collections::HashSet<&str> = gone.iter().map(String::as_str).collect();
                held.entities.retain(|e| !gone.contains(e.as_str()));
            }
            true
        })
    }

    /// Sets the expiry of a held map; false when the map is not known.
    pub fn set_expiry(&self, tenant: &str, id: &str, at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        self.with(now, |inner| {
            let Some(held) = inner.tenants.get_mut(tenant).and_then(|maps| maps.get_mut(id)) else { return false };
            let before = std::mem::replace(&mut held.expires_at, at);
            inner.by_expiry.remove(&(before, tenant.to_string(), id.to_string()));
            inner.by_expiry.insert((at, tenant.to_string(), id.to_string()));
            true
        })
    }

    /// Removes a held map; false when the map is not known.
    pub fn remove(&self, tenant: &str, id: &str, now: DateTime<Utc>) -> bool {
        self.with(now, |inner| {
            let Some(maps) = inner.tenants.get_mut(tenant) else { return false };
            let Some(held) = maps.remove(id) else { return false };
            if maps.is_empty() {
                inner.tenants.remove(tenant);
            }
            inner.by_expiry.remove(&(held.expires_at, tenant.to_string(), held.id));
            true
        })
    }
}

/// A new EntityMap id.
pub fn new_id() -> String {
    format!("urn:ngsi-ld:EntityMap:{}", uuid::Uuid::new_v4())
}

fn format(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

/// The EntityMap as mandated by clause 5.2.39 (members in compacted form; none of them is
/// affected by a user @context, all are core terms or Entity ids).
pub fn render(held: &Held) -> Map<String, Value> {
    let entities: Map<String, Value> = held.entities.iter().map(|id| (id.clone(), json!([LOCAL]))).collect();
    let mut out = Map::new();
    out.insert("id".into(), json!(held.id));
    out.insert("type".into(), json!("EntityMap"));
    out.insert("expiresAt".into(), json!(format(held.expires_at)));
    out.insert("entityMap".into(), Value::Object(entities));
    out.insert("linkedMaps".into(), json!({}));
    out
}

/// A requested lifetime: an ISO 8601 duration (`PnYnMnWnDTnHnMnS`, a decimal fraction only on
/// the seconds), added to a moment with calendar arithmetic for years and months.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lifetime {
    months: u64,
    seconds: f64,
}

impl Lifetime {
    pub fn parse(text: &str) -> NgsiResult<Self> {
        let bad = || {
            NgsiError::bad_data(format!(
                "entityMapLifetime {text:?} is not an ISO 8601 duration such as PT1H or P1DT12H (Table 6.4.3.2-1)"
            ))
        };
        let body = text.strip_prefix('P').ok_or_else(bad)?;
        let (date, time) = match body.split_once('T') {
            Some((_, "")) => return Err(bad()),
            Some((d, t)) => (d, Some(t)),
            None => (body, None),
        };
        if date.is_empty() && time.is_none() {
            return Err(bad());
        }
        let (mut months, mut seconds) = (0u64, 0f64);
        for (part, units) in [(date, "YMWD"), (time.unwrap_or_default(), "HMS")] {
            let mut rest = part;
            let mut last = None;
            while !rest.is_empty() {
                let end = rest.find(|c: char| c.is_ascii_alphabetic()).ok_or_else(bad)?;
                let (number, unit) = (&rest[..end], rest.as_bytes()[end] as char);
                let position = units.find(unit).ok_or_else(bad)?;
                if last.is_some_and(|l| position <= l) || number.is_empty() {
                    return Err(bad());
                }
                last = Some(position);
                rest = &rest[end + 1..];
                let fraction = number.contains(['.', ',']);
                if fraction && !(units == "HMS" && unit == 'S' && rest.is_empty()) {
                    return Err(NgsiError::not_supported("an entityMapLifetime with a fraction other than on seconds"));
                }
                let n: f64 = number.replace(',', ".").parse().map_err(|_| bad())?;
                if !n.is_finite() || n < 0.0 || (!fraction && !number.bytes().all(|b| b.is_ascii_digit())) {
                    return Err(bad());
                }
                let whole = n as u64;
                match (units, unit) {
                    ("YMWD", 'Y') => months = months.saturating_add(whole.saturating_mul(12)),
                    ("YMWD", 'M') => months = months.saturating_add(whole),
                    ("YMWD", 'W') => seconds += n * 604_800.0,
                    ("YMWD", 'D') => seconds += n * 86_400.0,
                    (_, 'H') => seconds += n * 3_600.0,
                    (_, 'M') => seconds += n * 60.0,
                    _ => seconds += n,
                }
            }
        }
        Ok(Self { months, seconds })
    }

    /// `from` plus this lifetime, or None when that is beyond what a DateTime holds.
    fn after(&self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let months = u32::try_from(self.months).ok()?;
        let moved = from.checked_add_months(Months::new(months))?;
        let micros = (self.seconds * 1_000_000.0).round();
        if micros > i64::MAX as f64 {
            return None;
        }
        moved.checked_add_signed(chrono::Duration::microseconds(micros as i64))
    }
}

/// The expiry of a new map: the requested lifetime if any, else `default`, kept between one
/// second and `max` after `now` (the broker sets the actual expiry, Table 6.4.3.2-1).
pub fn expiry(now: DateTime<Utc>, requested: Option<Lifetime>, default: Duration, max: Duration) -> DateTime<Utc> {
    let latest = now + chrono::Duration::from_std(max).unwrap_or(chrono::Duration::days(1));
    let earliest = now + chrono::Duration::seconds(1);
    let wanted = match requested {
        Some(lifetime) => lifetime.after(now).unwrap_or(latest),
        None => now + chrono::Duration::from_std(default).unwrap_or(chrono::Duration::hours(1)),
    };
    wanted.clamp(earliest, latest)
}

/// The new expiry an Update EntityMap fragment asks for (clause 5.14.2), if any. Output-only
/// members (entityMap, linkedMaps) and @context are ignored; `type` must be "EntityMap" and `id`
/// the target's; `expiresAt` must be a DateTime not in the past and is kept at most `max` after
/// `now`. Only the expiry can be changed (a map fixes its Entities, clause 4.3.6.7).
pub fn update_expiry(
    fragment: &Map<String, Value>,
    target: &str,
    now: DateTime<Utc>,
    max: Duration,
) -> NgsiResult<Option<DateTime<Utc>>> {
    let mut expiry = None;
    for (name, value) in fragment {
        match name.as_str() {
            "@context" | "entityMap" | "linkedMaps" => {}
            "type" if value == "EntityMap" => {}
            "type" => return Err(NgsiError::bad_data("type of an EntityMap shall be \"EntityMap\" (Table 5.2.39-1)")),
            "id" if value.as_str() == Some(target) => {}
            "id" => return Err(NgsiError::bad_data("the fragment names another EntityMap id")),
            "expiresAt" => {
                let at = value
                    .as_str()
                    .and_then(|t| DateTime::parse_from_rfc3339(t.trim()).ok())
                    .map(|t| t.with_timezone(&Utc))
                    .ok_or_else(|| NgsiError::bad_data("expiresAt must be a DateTime (Table 5.2.39-1)"))?;
                if at <= now {
                    return Err(NgsiError::bad_data("expiresAt is not in the future"));
                }
                let latest = now + chrono::Duration::from_std(max).unwrap_or(chrono::Duration::days(1));
                expiry = Some(at.min(latest));
            }
            other => {
                return Err(NgsiError::bad_data(format!("{other:?} is not a member of an EntityMap (Table 5.2.39-1)")));
            }
        }
    }
    Ok(expiry)
}

/// TooManyResults for a map that would hold more than `cap` Entities: a map is never truncated.
pub fn too_many(cap: usize) -> NgsiError {
    NgsiError::new(
        ErrorKind::TooManyResults,
        format!(
            "the EntityMap would hold more than {cap} Entities (ANTARES_ENTITY_MAP_MAX_ENTITIES); narrow the query"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    const HOUR: Duration = Duration::from_secs(3600);
    const DAY: Duration = Duration::from_secs(86_400);

    #[test]
    fn lifetimes() {
        let now = at("2026-01-31T10:00:00Z");
        let cases = [
            ("PT1H", "2026-01-31T11:00:00Z"),
            ("PT90M", "2026-01-31T11:30:00Z"),
            ("PT1.5S", "2026-01-31T10:00:01.500Z"),
            ("P1D", "2026-02-01T10:00:00Z"),
            ("P1W", "2026-02-07T10:00:00Z"),
            ("P1M", "2026-02-28T10:00:00Z"),
            ("P1DT2H3M4S", "2026-02-01T12:03:04Z"),
        ];
        for (text, want) in cases {
            let got = Lifetime::parse(text).unwrap().after(now).unwrap();
            assert_eq!(got, at(want), "{text}");
        }
        for bad in ["", "P", "PT", "1H", "PT1", "PTH", "P1H", "PT1D", "P1D1Y", "PT-1H", "PT1H ", "pt1h", "PT1.5.0S"] {
            let e = Lifetime::parse(bad).unwrap_err();
            assert_eq!(e.kind, ErrorKind::BadRequestData, "{bad}");
        }
        assert_eq!(Lifetime::parse("PT0.5H").unwrap_err().kind, ErrorKind::OperationNotSupported);
    }

    #[test]
    fn expiry_is_kept_between_one_second_and_the_maximum() {
        let now = at("2026-01-31T10:00:00Z");
        assert_eq!(expiry(now, None, HOUR, DAY), at("2026-01-31T11:00:00Z"));
        assert_eq!(expiry(now, Some(Lifetime::parse("PT2H").unwrap()), HOUR, DAY), at("2026-01-31T12:00:00Z"));
        assert_eq!(expiry(now, Some(Lifetime::parse("P30D").unwrap()), HOUR, DAY), at("2026-02-01T10:00:00Z"));
        assert_eq!(expiry(now, Some(Lifetime::parse("PT0S").unwrap()), HOUR, DAY), at("2026-01-31T10:00:01Z"));
        assert_eq!(expiry(now, Some(Lifetime::parse("P99999999999Y").unwrap()), HOUR, DAY), at("2026-02-01T10:00:00Z"));
    }

    #[test]
    fn a_full_tenant_refuses_new_maps_and_keeps_its_live_ones() {
        // Boundary times one microsecond apart, tenants with unrelated labels, ids out of order.
        let now = at("2027-06-30T23:59:59.999999Z");
        let maps = EntityMaps::new(2, 100);
        let held = |id: &str, micros: i64| Held {
            id: id.into(),
            expires_at: now + chrono::Duration::microseconds(micros),
            entities: vec![format!("urn:ngsi-ld:Gauge:{id}")],
            origin: Default::default(),
        };
        maps.insert("ward-7", held("z9", 500), now).unwrap();
        maps.insert("ward-7", held("a1", 2_000), now).unwrap();
        maps.insert("annex", held("z9", 1), now).unwrap();
        // ward-7 is full: the third map is refused, nothing is dropped, annex is not affected.
        let refused = maps.insert("ward-7", held("m5", 9_000), now).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Conflict);
        assert!(refused.detail.contains("first expires at 2027-07-01T00:00:00.000499Z"), "{}", refused.detail);
        assert_eq!(maps.admit("ward-7", now).unwrap_err().kind, ErrorKind::Conflict);
        assert_eq!(maps.get("ward-7", "z9", now).unwrap().expires_at, now + chrono::Duration::microseconds(500));
        assert!(maps.get("ward-7", "a1", now).is_some() && maps.get("ward-7", "m5", now).is_none());
        maps.admit("annex", now).unwrap();
        // One microsecond before its expiresAt a map is held; at its expiresAt it is not, and
        // its place is free.
        let edge = now + chrono::Duration::microseconds(499);
        assert!(maps.get("ward-7", "z9", edge).is_some());
        assert_eq!(maps.insert("ward-7", held("m5", 9_000), edge).unwrap_err().kind, ErrorKind::Conflict);
        let expiry = now + chrono::Duration::microseconds(500);
        assert!(maps.get("ward-7", "z9", expiry).is_none());
        maps.insert("ward-7", held("m5", 9_000), expiry).unwrap();
        // Deleting a map frees its place too.
        assert_eq!(maps.admit("ward-7", expiry).unwrap_err().kind, ErrorKind::Conflict);
        assert!(maps.remove("ward-7", "a1", expiry));
        maps.insert("ward-7", held("b2", 9_000), expiry).unwrap();
        assert!(!maps.set_expiry("annex", "z9", expiry + chrono::Duration::hours(1), expiry));
        assert!(!maps.remove("annex", "z9", expiry));
    }

    fn map(id: &str, expires_at: DateTime<Utc>) -> Held {
        Held { id: id.into(), expires_at, entities: vec![format!("urn:ngsi-ld:Kiln:{id}")], origin: Default::default() }
    }

    #[test]
    fn expired_maps_of_inactive_tenants_are_reclaimed_by_any_access() {
        let t0 = at("2031-02-28T22:00:00Z");
        let s = |n: i64| t0 + chrono::Duration::seconds(n);
        let maps = EntityMaps::new(10, 10);
        maps.insert("kiln-4", map("k1", s(3)), t0).unwrap();
        maps.insert("dock-11", map("d1", s(1)), t0).unwrap();
        maps.insert("yard", map("y1", s(2)), t0).unwrap();
        maps.insert("yard", map("y2", s(9)), t0).unwrap();
        assert_eq!(maps.held(), (4, 4));
        // Just before its expiry nothing is reclaimed; at it, an access in an unrelated tenant
        // removes dock-11's map although dock-11 is never addressed again.
        assert!(maps.get("elsewhere", "x", s(1) - chrono::Duration::microseconds(1)).is_none());
        assert_eq!(maps.held(), (4, 4));
        assert!(maps.get("elsewhere", "x", s(1)).is_none());
        assert_eq!(maps.held(), (3, 3));
        maps.admit("elsewhere", s(2) + chrono::Duration::milliseconds(500)).unwrap();
        assert_eq!(maps.held(), (2, 2));
        // Unexpired maps are untouched.
        assert_eq!(maps.get("kiln-4", "k1", s(2)).map(|m| m.expires_at), Some(s(3)));
        assert_eq!(maps.get("yard", "y2", s(8)).map(|m| m.expires_at), Some(s(9)));
        assert_eq!(maps.held(), (1, 1));
        assert!(maps.get("yard", "y2", s(9)).is_none());
        assert_eq!(maps.held(), (0, 0));
    }

    #[test]
    fn the_process_ceiling_refuses_without_naming_other_tenants() {
        let now = at("2029-11-05T05:05:05Z");
        let later = now + chrono::Duration::hours(4);
        let maps = EntityMaps::new(3, 4);
        for id in ["n-a", "n-b", "n-c"] {
            maps.insert("north", map(id, later), now).unwrap();
        }
        maps.insert("south", map("s-a", later + chrono::Duration::minutes(7)), now).unwrap();
        // The process holds four live maps: a tenant with room of its own is refused with a
        // diagnostic about the process only.
        for tenant in ["west", "south"] {
            let e = maps.insert(tenant, map("w-a", later), now).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict);
            assert!(e.detail.contains("ANTARES_ENTITY_MAPS_TOTAL_MAX"), "{}", e.detail);
            for secret in ["north", "south", "n-a", "s-a", "2029", "05:05", "3", "4"] {
                assert!(!e.detail.contains(secret), "{tenant}: {} names {secret}", e.detail);
            }
            assert_eq!(maps.admit(tenant, now).unwrap_err().detail, e.detail);
        }
        // A tenant at its own limit is told about its own maps.
        let e = maps.insert("north", map("n-d", later), now).unwrap_err();
        assert!(e.detail.contains("ANTARES_ENTITY_MAPS_MAX") && e.detail.contains("2029-11-05T09:05:05.000000Z"));
        assert!(!e.detail.contains("09:12:05"), "{}", e.detail);
        assert_eq!(maps.held(), (4, 4));
    }

    #[test]
    fn deletion_expiry_and_extension_keep_the_ceiling_exact() {
        let t0 = at("2028-07-14T12:00:00Z");
        let m = |n: i64| t0 + chrono::Duration::minutes(n);
        let maps = EntityMaps::new(2, 2);
        maps.insert("t-3", map("a", m(10)), t0).unwrap();
        maps.insert("t-1", map("b", m(30)), t0).unwrap();
        assert!(maps.insert("t-2", map("c", m(60)), t0).is_err());
        // Deleting frees a place in the process.
        assert!(maps.remove("t-1", "b", t0));
        assert!(!maps.remove("t-1", "b", t0));
        maps.insert("t-2", map("c", m(60)), t0).unwrap();
        assert!(maps.admit("t-1", t0).is_err());
        // Extending a map moves it in the index: at its former expiry it is still held.
        assert!(maps.set_expiry("t-3", "a", m(90), t0));
        assert!(maps.admit("t-1", m(10)).is_err());
        assert_eq!(maps.get("t-3", "a", m(10)).map(|h| h.expires_at), Some(m(90)));
        // Expiry frees a place at the expiresAt, not a microsecond before.
        assert!(maps.admit("t-1", m(60) - chrono::Duration::microseconds(1)).is_err());
        maps.insert("t-1", map("d", m(120)), m(60)).unwrap();
        assert!(maps.get("t-2", "c", m(60)).is_none());
        assert_eq!(maps.held(), (2, 2));
        assert!(!maps.set_expiry("t-2", "c", m(200), m(60)));
    }

    #[test]
    fn concurrent_creations_never_exceed_the_ceiling() {
        let now = at("2030-01-01T00:00:00Z");
        let maps = EntityMaps::new(5, 6);
        let admitted = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for worker in 0..8 {
                let (maps, admitted) = (&maps, &admitted);
                scope.spawn(move || {
                    for n in 0..3 {
                        let held = map(&format!("w{worker}-{n}"), now + chrono::Duration::hours(1));
                        if maps.insert(&format!("t{}", worker % 3), held, now).is_ok() {
                            admitted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        assert_eq!(admitted.into_inner(), 6);
        assert_eq!(maps.held(), (6, 6));
        let inner = maps.inner.lock().unwrap();
        assert!(inner.tenants.values().all(|t| t.len() <= 5));
    }

    #[test]
    fn update_fragments() {
        let now = at("2026-01-31T10:00:00Z");
        let f = |v: Value| update_expiry(v.as_object().unwrap(), "urn:m", now, DAY);
        assert_eq!(f(json!({})).unwrap(), None);
        assert_eq!(
            f(json!({"expiresAt": "2026-01-31T12:00:00Z", "entityMap": {"x": ["y"]}, "linkedMaps": {}, "type": "EntityMap",
                "id": "urn:m", "@context": "x"}))
            .unwrap(),
            Some(at("2026-01-31T12:00:00Z"))
        );
        assert_eq!(f(json!({"expiresAt": "2027-01-01T00:00:00Z"})).unwrap(), Some(at("2026-02-01T10:00:00Z")));
        for bad in [
            json!({"expiresAt": "tomorrow"}),
            json!({"expiresAt": 5}),
            json!({"expiresAt": "2026-01-31T09:00:00Z"}),
            json!({"type": "Entity"}),
            json!({"id": "urn:other"}),
            json!({"colour": "red"}),
        ] {
            assert_eq!(f(bad.clone()).unwrap_err().kind, ErrorKind::BadRequestData, "{bad}");
        }
    }

    #[test]
    fn rendering() {
        let held = Held {
            id: "urn:m".into(),
            expires_at: at("2026-01-31T10:00:00Z"),
            entities: vec!["urn:b".into(), "urn:a".into()],
            origin: Default::default(),
        };
        assert_eq!(
            Value::Object(render(&held)),
            json!({"id": "urn:m", "type": "EntityMap", "expiresAt": "2026-01-31T10:00:00.000000Z",
                "entityMap": {"urn:b": ["@none"], "urn:a": ["@none"]}, "linkedMaps": {}})
        );
    }
}
