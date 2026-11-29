//! The aggregated temporal representation (clause 4.5.19): each attribute of a temporal entity
//! becomes an object holding, per aggregation method, one `[value, start, end]` triple per period
//! that holds instances (Annex C.5.14 lists only those periods).
//!
//! Periods start at `timeAt` for `after` and `between` queries, and at the entity's earliest
//! selected instance otherwise; they follow each other without gaps, each `aggrPeriodDuration`
//! long. A zero duration (the default) is one period spanning the queried range. Instances are
//! placed by the queried time property (`observedAt` unless `timeproperty` says otherwise).
//! The methods follow Tables 4.5.19.1-1 to 4.5.19.1-3; where a table says N/A for the data, the
//! value is `null`. Deletion records (NGSI-LD Null) count as updates in `totalCount` only. The
//! standard deviation is the population one, which the clause does not specify.

use crate::error::{NgsiError, NgsiResult};
use crate::model::vocab::NGSI_NULL;
use crate::temporal::{TimeQuery, TimeRel, parse_datetime};
use chrono::{DateTime, Datelike, Months, Timelike, Utc};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The members of a temporal entity that are not attributes.
const ENTITY_MEMBERS: [&str; 7] = ["id", "type", "@context", "createdAt", "modifiedAt", "deletedAt", "scope"];

/// An aggregation method (clause 4.5.19.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Avg,
    DistinctCount,
    Max,
    Min,
    Stddev,
    Sum,
    Sumsq,
    TotalCount,
}

const METHODS: [(&str, Method); 8] = [
    ("avg", Method::Avg),
    ("distinctCount", Method::DistinctCount),
    ("max", Method::Max),
    ("min", Method::Min),
    ("stddev", Method::Stddev),
    ("sum", Method::Sum),
    ("sumsq", Method::Sumsq),
    ("totalCount", Method::TotalCount),
];

impl Method {
    fn name(self) -> &'static str {
        METHODS.iter().find(|(_, m)| *m == self).map_or("", |(n, _)| n)
    }

    /// Reads `aggrMethods`: names given as one or more comma separated lists; repeats are kept once.
    pub fn parse_list(items: &[String]) -> NgsiResult<Vec<Self>> {
        let mut methods = Vec::new();
        for name in items.iter().flat_map(|i| i.split(',')).map(str::trim).filter(|n| !n.is_empty()) {
            let method = METHODS.iter().find(|(n, _)| *n == name).map(|(_, m)| *m).ok_or_else(|| {
                NgsiError::bad_data(format!("{name:?} is not an aggregation method (clause 4.5.19.1)"))
            })?;
            if !methods.contains(&method) {
                methods.push(method);
            }
        }
        if methods.is_empty() {
            return Err(NgsiError::bad_data("aggregatedValues needs aggrMethods (Table 6.18.3.2-1)"));
        }
        Ok(methods)
    }
}

/// An ISO 8601 duration (clause 4.5.19.1): calendar months, and a fixed part in microseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Period {
    months: u32,
    micros: i64,
}

impl Period {
    /// Reads `P[n]Y[n]M[n]DT[n]H[n]M[n]S` or `P[n]W`; seconds may have a fraction.
    pub fn parse(text: &str) -> NgsiResult<Self> {
        let bad = || {
            NgsiError::bad_data(format!("aggrPeriodDuration {text:?} is not an ISO 8601 duration (clause 4.5.19.1)"))
        };
        let rest = text.trim().strip_prefix('P').ok_or_else(bad)?;
        let (date, time) = match rest.split_once('T') {
            Some((_, "")) => return Err(bad()),
            Some((d, t)) => (d, t),
            None => (rest, ""),
        };
        if date.is_empty() && time.is_empty() {
            return Err(bad());
        }
        let mut period = Self::default();
        for (number, unit) in elements(date).ok_or_else(bad)? {
            let whole = number.parse::<u32>().map_err(|_| bad())?;
            match unit {
                'Y' => {
                    period.months = period.months.checked_add(whole.checked_mul(12).ok_or_else(bad)?).ok_or_else(bad)?
                }
                'M' => period.months = period.months.checked_add(whole).ok_or_else(bad)?,
                'W' => period.micros += i64::from(whole) * 7 * 86_400_000_000,
                'D' => period.micros += i64::from(whole) * 86_400_000_000,
                _ => return Err(bad()),
            }
        }
        for (number, unit) in elements(time).ok_or_else(bad)? {
            let scale = match unit {
                'H' => 3_600_000_000.0,
                'M' => 60_000_000.0,
                'S' => 1_000_000.0,
                _ => return Err(bad()),
            };
            let amount: f64 = number.parse().map_err(|_| bad())?;
            period.micros += (amount * scale).round() as i64;
        }
        Ok(period)
    }

    fn is_zero(self) -> bool {
        self.months == 0 && self.micros == 0
    }

    /// The start of period `k` of a sequence that starts at `anchor`.
    fn start(self, anchor: i64, k: i64) -> Option<i64> {
        let mut at = DateTime::<Utc>::from_timestamp_micros(anchor)?;
        if self.months > 0 {
            at = at.checked_add_months(Months::new(self.months.checked_mul(u32::try_from(k).ok()?)?))?;
        }
        Some(at.timestamp_micros() + self.micros.checked_mul(k)?)
    }
}

/// The (number, designator) elements of one part of a duration, or None if malformed.
fn elements(part: &str) -> Option<Vec<(&str, char)>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in part.char_indices() {
        if c.is_ascii_alphabetic() {
            let number = &part[start..i];
            if number.is_empty() {
                return None;
            }
            out.push((number, c));
            start = i + 1;
        }
    }
    (start == part.len()).then_some(out)
}

/// What an aggregated retrieval or query asks for.
#[derive(Debug, Clone)]
pub struct Aggregation {
    pub methods: Vec<Method>,
    pub period: Period,
}

/// One instance as aggregation sees it: when, and its value (None for a deletion record).
struct Point<'a> {
    at: i64,
    value: Option<&'a Value>,
}

/// The aggregated representation of a compacted temporal entity; `time` is the compacted name of
/// the Temporal Property that places instances in periods.
pub fn entity(
    compacted: &Map<String, Value>,
    aggregation: &Aggregation,
    time: &str,
    query: Option<&TimeQuery>,
) -> Map<String, Value> {
    let attributes: Vec<(&String, Vec<&Map<String, Value>>)> = compacted
        .iter()
        .filter(|(k, _)| !ENTITY_MEMBERS.contains(&k.as_str()))
        .map(|(k, v)| (k, instances(v)))
        .filter(|(_, i)| !i.is_empty())
        .collect();
    let earliest = attributes.iter().flat_map(|(_, i)| i.iter().filter_map(|i| time_of(i, time))).min();
    let mut out: Map<String, Value> = compacted
        .iter()
        .filter(|(k, _)| ENTITY_MEMBERS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Some(range) = Range::of(query, earliest, &attributes, time) else { return out };
    for (name, instances) in attributes {
        if let Some(value) = attribute(&instances, aggregation, time, &range) {
            out.insert(name.clone(), value);
        }
    }
    out
}

fn instances(value: &Value) -> Vec<&Map<String, Value>> {
    match value {
        Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
        Value::Object(one) if one.contains_key("type") => vec![one],
        _ => Vec::new(),
    }
}

fn time_of(instance: &Map<String, Value>, time: &str) -> Option<i64> {
    instance.get(time).and_then(Value::as_str).and_then(|t| parse_datetime(t).ok())
}

/// The first period's start, and the end reported for a zero duration.
struct Range {
    anchor: i64,
    end: i64,
}

impl Range {
    fn of(
        query: Option<&TimeQuery>,
        earliest: Option<i64>,
        attributes: &[(&String, Vec<&Map<String, Value>>)],
        time: &str,
    ) -> Option<Self> {
        let latest = attributes.iter().flat_map(|(_, i)| i.iter().filter_map(|i| time_of(i, time))).max();
        let (anchor, end) = match query {
            Some(TimeQuery { rel: TimeRel::Between, at, end: Some(end), .. }) => (*at, *end),
            Some(TimeQuery { rel: TimeRel::After | TimeRel::Between, at, .. }) => (*at, latest?),
            Some(TimeQuery { rel: TimeRel::Before, at, .. }) => (earliest?, *at),
            None => (earliest?, latest?),
        };
        Some(Self { anchor, end })
    }
}

/// The aggregated form of one attribute: one object, or one per datasetId when there are several.
fn attribute(instances: &[&Map<String, Value>], aggregation: &Aggregation, time: &str, range: &Range) -> Option<Value> {
    let kind = instances[0].get("type").and_then(Value::as_str).unwrap_or("Property").to_string();
    let member = value_member(&kind);
    let mut datasets: Vec<(Option<&Value>, Vec<Point>)> = Vec::new();
    for instance in instances {
        let Some(at) = time_of(instance, time) else { continue };
        let value = instance.get(member).filter(|v| !is_null(v));
        let dataset = instance.get("datasetId");
        match datasets.iter_mut().find(|(d, _)| *d == dataset) {
            Some((_, points)) => points.push(Point { at, value }),
            None => datasets.push((dataset, vec![Point { at, value }])),
        }
    }
    let mut objects: Vec<Value> = datasets
        .into_iter()
        .filter_map(|(dataset, points)| {
            let mut object = periods(&points, aggregation, range, &kind)?;
            if let Some(dataset) = dataset {
                object.insert("datasetId".into(), dataset.clone());
            }
            Some(Value::Object(object))
        })
        .collect();
    match objects.len() {
        0 => None,
        1 => objects.pop(),
        _ => Some(Value::Array(objects)),
    }
}

fn value_member(kind: &str) -> &'static str {
    match kind {
        "Relationship" => "object",
        "LanguageProperty" => "languageMap",
        "ListProperty" => "valueList",
        "ListRelationship" => "objectList",
        "JsonProperty" => "json",
        "VocabProperty" => "vocab",
        _ => "value",
    }
}

fn is_null(value: &Value) -> bool {
    match value {
        Value::String(s) => s == NGSI_NULL,
        Value::Object(o) => o.get("@none").and_then(Value::as_str) == Some(NGSI_NULL) && o.len() == 1,
        Value::Array(a) => {
            a.len() == 1 && a.first().is_some_and(|v| is_null(v) || v.get("object").is_some_and(is_null))
        }
        _ => false,
    }
}

/// The `{type, <method>: [[value, start, end], ...]}` object of one attribute (or dataset).
fn periods(points: &[Point], aggregation: &Aggregation, range: &Range, kind: &str) -> Option<Map<String, Value>> {
    let mut buckets: BTreeMap<i64, Vec<&Point>> = BTreeMap::new();
    for point in points {
        if let Some(k) = period_index(aggregation.period, range.anchor, point.at) {
            buckets.entry(k).or_default().push(point);
        }
    }
    if buckets.is_empty() {
        return None;
    }
    let mut object = Map::new();
    object.insert("type".into(), json!(kind));
    for method in &aggregation.methods {
        let triples: Vec<Value> = buckets
            .iter()
            .map(|(k, members)| {
                let (start, end) = bounds(aggregation.period, range, *k);
                json!([apply(*method, members, kind), period_time(start), period_time(end)])
            })
            .collect();
        object.insert(method.name().into(), Value::Array(triples));
    }
    Some(object)
}

/// The period an instance at `at` falls in, or None before the first period.
fn period_index(period: Period, anchor: i64, at: i64) -> Option<i64> {
    if at < anchor {
        return None;
    }
    if period.is_zero() {
        return Some(0);
    }
    if period.months == 0 {
        return Some((at - anchor) / period.micros);
    }
    // Calendar months: estimate from 28-day months, then step to the period holding `at`.
    let mut k = (at - anchor) / ((i64::from(period.months) * 28 * 86_400_000_000) + period.micros);
    while period.start(anchor, k + 1).is_some_and(|next| next <= at) {
        k += 1;
    }
    while k > 0 && period.start(anchor, k).is_some_and(|start| start > at) {
        k -= 1;
    }
    Some(k)
}

fn bounds(period: Period, range: &Range, k: i64) -> (i64, i64) {
    if period.is_zero() {
        return (range.anchor, range.end);
    }
    let start = period.start(range.anchor, k).unwrap_or(range.anchor);
    (start, period.start(range.anchor, k + 1).unwrap_or(range.end))
}

/// A period bound, to the second unless it has a fraction.
fn period_time(micros: i64) -> String {
    let Some(at) = DateTime::<Utc>::from_timestamp_micros(micros) else { return String::new() };
    if micros % 1_000_000 == 0 {
        at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    } else {
        at.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
    }
}

/// A value as Tables 4.5.19.1-1 and -2 classify it.
#[derive(Debug, Clone, PartialEq)]
enum Datum {
    Number(f64),
    Text(String),
    Size(f64),
    /// DateTime, Date or Time, with its sort key; a Time also has its seconds of the day.
    Moment(String, i64, Option<f64>),
    Other,
}

fn datum(value: &Value, kind: &str) -> Datum {
    if matches!(kind, "Relationship" | "ListRelationship" | "VocabProperty") {
        return Datum::Other;
    }
    match value {
        Value::Number(n) => n.as_f64().map_or(Datum::Other, Datum::Number),
        Value::Bool(b) => Datum::Number(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => Datum::Text(s.clone()),
        Value::Array(items) => Datum::Size(items.len() as f64),
        Value::Object(o) => moment(o).unwrap_or(Datum::Other),
        Value::Null => Datum::Other,
    }
}

/// A typed literal `{"@type": "DateTime" | "Date" | "Time", "@value": ...}`.
fn moment(object: &Map<String, Value>) -> Option<Datum> {
    let kind = object.get("@type")?.as_str()?;
    let text = object.get("@value")?.as_str()?.to_string();
    let kind = kind.rsplit(['/', '#', ':']).next().unwrap_or(kind);
    match kind {
        "DateTime" => parse_datetime(&text).ok().map(|key| Datum::Moment(text, key, None)),
        "Date" => chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d")
            .ok()
            .map(|d| Datum::Moment(text, i64::from(d.num_days_from_ce()), None)),
        "Time" => chrono::NaiveTime::parse_from_str(&text, "%H:%M:%S%.f").ok().map(|t| {
            let seconds = f64::from(t.num_seconds_from_midnight()) + f64::from(t.nanosecond()) / 1e9;
            Datum::Moment(text, (seconds * 1e6) as i64, Some(seconds))
        }),
        _ => None,
    }
}

fn apply(method: Method, members: &[&Point], kind: &str) -> Value {
    let values: Vec<&Value> = members.iter().filter_map(|p| p.value).collect();
    match method {
        Method::TotalCount => json!(members.len()),
        Method::DistinctCount => {
            let mut seen: Vec<String> = values.iter().map(|v| v.to_string()).collect();
            seen.sort();
            seen.dedup();
            json!(seen.len())
        }
        _ => {
            let data: Vec<Datum> = values.iter().map(|v| datum(v, kind)).collect();
            if data.is_empty() {
                return Value::Null;
            }
            statistic(method, &data)
        }
    }
}

/// avg, max, min, stddev, sum and sumsq over values of one kind; null where N/A.
fn statistic(method: Method, data: &[Datum]) -> Value {
    let numbers: Option<Vec<f64>> =
        data.iter().map(|d| if let Datum::Number(n) = d { Some(*n) } else { None }).collect();
    let sizes: Option<Vec<f64>> = data.iter().map(|d| if let Datum::Size(n) = d { Some(*n) } else { None }).collect();
    if let Some(n) = numbers.as_deref() {
        return number(method, n, true);
    }
    if let Some(n) = sizes.as_deref() {
        return number(method, n, false);
    }
    let texts: Option<Vec<&str>> =
        data.iter().map(|d| if let Datum::Text(s) = d { Some(s.as_str()) } else { None }).collect();
    if let Some(texts) = texts {
        return match method {
            Method::Max => texts.iter().max().map_or(Value::Null, |s| json!(s)),
            Method::Min => texts.iter().min().map_or(Value::Null, |s| json!(s)),
            _ => Value::Null,
        };
    }
    moments(method, data)
}

/// Numbers (and Booleans as 1 and 0), or array sizes, which have no stddev or sumsq.
fn number(method: Method, values: &[f64], spread: bool) -> Value {
    let n = values.len() as f64;
    let sum: f64 = values.iter().sum();
    let sumsq: f64 = values.iter().map(|v| v * v).sum();
    let result = match method {
        Method::Avg => sum / n,
        Method::Sum => sum,
        Method::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        Method::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
        Method::Sumsq if spread => sumsq,
        Method::Stddev if spread => (sumsq / n - (sum / n).powi(2)).max(0.0).sqrt(),
        _ => return Value::Null,
    };
    serde_json::Number::from_f64(result).map_or(Value::Null, Value::Number)
}

/// DateTime, Date and Time values: max and min, and avg for Time.
fn moments(method: Method, data: &[Datum]) -> Value {
    let moments: Option<Vec<(&String, i64, Option<f64>)>> =
        data.iter().map(|d| if let Datum::Moment(t, k, s) = d { Some((t, *k, *s)) } else { None }).collect();
    let Some(moments) = moments else { return Value::Null };
    match method {
        Method::Max => moments.iter().max_by_key(|m| m.1).map_or(Value::Null, |m| json!(m.0)),
        Method::Min => moments.iter().min_by_key(|m| m.1).map_or(Value::Null, |m| json!(m.0)),
        Method::Avg => {
            let seconds: Option<Vec<f64>> = moments.iter().map(|m| m.2).collect();
            seconds.map_or(Value::Null, |s| {
                let avg = s.iter().sum::<f64>() / s.len() as f64;
                let t = chrono::NaiveTime::from_num_seconds_from_midnight_opt(avg as u32, 0).unwrap_or_default();
                json!(t.format("%H:%M:%S").to_string())
            })
        }
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speed() -> Map<String, Value> {
        let p = |v: Value, at: &str| json!({"type": "Property", "value": v, "observedAt": at});
        json!({"id": "urn:ngsi-ld:Vehicle:a", "type": "Vehicle",
            "speed": [p(json!(120), "2020-08-01T12:03:00Z"), p(json!(80), "2020-08-01T12:05:00Z"),
                      p(json!(100), "2020-08-01T12:07:00Z")],
            "fuelLevel": [p(json!(67), "2020-08-01T12:03:00Z"), p(json!(53), "2020-08-01T13:05:00Z"),
                          p(json!(40), "2020-08-01T14:07:00Z")]})
        .as_object()
        .cloned()
        .unwrap()
    }

    fn agg(methods: &str, period: &str) -> Aggregation {
        Aggregation { methods: Method::parse_list(&[methods.into()]).unwrap(), period: Period::parse(period).unwrap() }
    }

    #[test]
    fn durations() {
        assert_eq!(Period::parse("PT1H").unwrap(), Period { months: 0, micros: 3_600_000_000 });
        assert_eq!(Period::parse("P1Y2M").unwrap(), Period { months: 14, micros: 0 });
        assert_eq!(Period::parse("P1W").unwrap().micros, 7 * 86_400_000_000);
        assert_eq!(Period::parse("P1DT0.5S").unwrap().micros, 86_400_500_000);
        assert!(Period::parse("PT0S").unwrap().is_zero());
        assert!(Period::parse("P0D").unwrap().is_zero());
        for bad in ["", "P", "PT", "1H", "PT1X", "P1H", "PTH", "P1DT"] {
            assert!(Period::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn methods() {
        assert_eq!(Method::parse_list(&["avg,max".into(), "avg".into()]).unwrap(), [Method::Avg, Method::Max]);
        assert!(Method::parse_list(&["mean".into()]).is_err());
        assert!(Method::parse_list(&[]).is_err());
    }

    #[test]
    fn periods_start_at_the_first_instance_and_skip_empty_ones() {
        let out = entity(&speed(), &agg("avg,max", "PT1H"), "observedAt", None);
        assert_eq!(
            out["speed"],
            json!({"type": "Property",
            "avg": [[100.0, "2020-08-01T12:03:00Z", "2020-08-01T13:03:00Z"]],
            "max": [[120.0, "2020-08-01T12:03:00Z", "2020-08-01T13:03:00Z"]]})
        );
        assert_eq!(out["fuelLevel"]["avg"].as_array().unwrap().len(), 3);
        assert_eq!(out["fuelLevel"]["avg"][1], json!([53.0, "2020-08-01T13:03:00Z", "2020-08-01T14:03:00Z"]));
        assert_eq!(out["id"], json!("urn:ngsi-ld:Vehicle:a"));
    }

    #[test]
    fn periods_start_at_time_at_for_after_and_between() {
        let q =
            TimeQuery::from_params(Some("between"), Some("2020-08-01T12:00:00Z"), Some("2020-08-01T13:00:00Z"), None)
                .unwrap()
                .unwrap();
        let out = entity(&speed(), &agg("sum,totalCount", "PT4M"), "observedAt", Some(&q));
        assert_eq!(
            out["speed"]["sum"],
            json!([
                [120.0, "2020-08-01T12:00:00Z", "2020-08-01T12:04:00Z"],
                [180.0, "2020-08-01T12:04:00Z", "2020-08-01T12:08:00Z"]
            ])
        );
        assert_eq!(out["speed"]["totalCount"][1][0], json!(2));
        // A zero duration is one period over the queried range.
        let out = entity(&speed(), &agg("min", "PT0S"), "observedAt", Some(&q));
        assert_eq!(out["speed"]["min"], json!([[80.0, "2020-08-01T12:00:00Z", "2020-08-01T13:00:00Z"]]));
    }

    #[test]
    fn calendar_months() {
        let q = TimeQuery::from_params(Some("after"), Some("2020-01-31T00:00:00Z"), None, None).unwrap().unwrap();
        let p = |v: i64, at: &str| json!({"type": "Property", "value": v, "observedAt": at});
        let e = json!({"id": "urn:x", "type": "T", "n": [p(1, "2020-02-15T00:00:00Z"), p(2, "2020-03-30T00:00:00Z")]});
        let out = entity(e.as_object().unwrap(), &agg("sum", "P1M"), "observedAt", Some(&q));
        assert_eq!(
            out["n"]["sum"],
            json!([
                [1.0, "2020-01-31T00:00:00Z", "2020-02-29T00:00:00Z"],
                [2.0, "2020-02-29T00:00:00Z", "2020-03-31T00:00:00Z"]
            ])
        );
    }

    #[test]
    fn values_by_data_type() {
        let p = |v: Value, at: &str| json!({"type": "Property", "value": v, "observedAt": at});
        let e = json!({"id": "urn:x", "type": "T",
            "name": [p(json!("b"), "2020-01-01T00:00:00Z"), p(json!("a"), "2020-01-01T00:01:00Z"), p(json!("b"), "2020-01-01T00:02:00Z")],
            "on": [p(json!(true), "2020-01-01T00:00:00Z"), p(json!(false), "2020-01-01T00:01:00Z")],
            "beds": [p(json!([1, 2]), "2020-01-01T00:00:00Z"), p(json!([1, 2, 3, 4]), "2020-01-01T00:01:00Z")],
            "gone": [p(json!(3), "2020-01-01T00:00:00Z"), p(json!(NGSI_NULL), "2020-01-01T00:01:00Z")],
            "ward": [{"type": "Relationship", "object": "urn:w:1", "observedAt": "2020-01-01T00:00:00Z"},
                     {"type": "Relationship", "object": "urn:w:2", "observedAt": "2020-01-01T00:01:00Z"}]});
        let all = agg("avg,distinctCount,max,min,stddev,sum,sumsq,totalCount", "PT0S");
        let out = entity(e.as_object().unwrap(), &all, "observedAt", None);
        let first = |attr: &str, m: &str| out[attr][m][0][0].clone();
        assert_eq!(
            (first("name", "max"), first("name", "min"), first("name", "avg")),
            (json!("b"), json!("a"), Value::Null)
        );
        assert_eq!(first("name", "distinctCount"), json!(2));
        assert_eq!((first("on", "avg"), first("on", "stddev")), (json!(0.5), json!(0.5)));
        assert_eq!(
            (first("beds", "avg"), first("beds", "max"), first("beds", "sumsq")),
            (json!(3.0), json!(4.0), Value::Null)
        );
        assert_eq!((first("gone", "sum"), first("gone", "totalCount")), (json!(3.0), json!(2)));
        assert_eq!((first("ward", "distinctCount"), first("ward", "max")), (json!(2), Value::Null));
    }

    #[test]
    fn datasets_are_aggregated_apart() {
        let p = |v: i64, ds: Option<&str>| {
            let mut i = json!({"type": "Property", "value": v, "observedAt": "2020-01-01T00:00:00Z"});
            if let Some(ds) = ds {
                i["datasetId"] = json!(ds);
            }
            i
        };
        let e = json!({"id": "urn:x", "type": "T", "pulse": [p(70, None), p(80, Some("urn:ngsi-ld:Dataset:monitor"))]});
        let out = entity(e.as_object().unwrap(), &agg("max", "PT0S"), "observedAt", None);
        let pulse = out["pulse"].as_array().unwrap();
        assert_eq!(pulse.len(), 2);
        assert_eq!(pulse[1]["datasetId"], json!("urn:ngsi-ld:Dataset:monitor"));
        assert_eq!(pulse[1]["max"][0][0], json!(80.0));
    }
}
