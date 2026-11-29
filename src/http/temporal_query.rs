//! The Query body (clause 5.2.23) of POST /temporal/entityOperations/query, read into the same
//! request as the GET form (clause 6.24 mirrors 6.18.3.2). Its temporal part is a TemporalQuery
//! (clause 5.2.21).

use super::common::param;
use super::representation::TemporalView;
use super::temporal::{Request, parse_last_n};
use crate::error::{NgsiError, NgsiResult};
use crate::query::QuerySpec;
use crate::temporal::TimeQuery;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Query members whose meaning Antares Core cannot honour in a temporal query yet; the GET form
/// answers the same parameters the same way.
const UNSUPPORTED_MEMBERS: [(&str, &str); 5] = [
    ("csf", "csf (context source filter)"),
    ("join", "linked entity retrieval (clause 4.5.23)"),
    ("joinLevel", "linked entity retrieval (clause 4.5.23)"),
    ("containedBy", "linked entity retrieval (clause 4.5.23)"),
    ("entityMap", "entity maps (clause 5.5.9.3)"),
];

fn strings(value: Option<&Value>, what: &str) -> NgsiResult<Vec<String>> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str().map(str::to_string).ok_or_else(|| NgsiError::bad_data(format!("{what} must hold strings")))
            })
            .collect(),
        Some(_) => Err(NgsiError::bad_data(format!("{what} must be a string or an array of strings"))),
    }
}

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> NgsiResult<Option<&'a str>> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(NgsiError::bad_data(format!("temporalQ.{key} must be a string"))),
    }
}

fn last_n(value: Option<&Value>) -> NgsiResult<Option<usize>> {
    match value {
        None => Ok(None),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(n) if n > 0 => Ok(Some(n as usize)),
            _ => Err(NgsiError::bad_data(format!("temporalQ.lastN must be a positive integer, got {n}"))),
        },
        Some(Value::String(s)) => parse_last_n(s).map(Some),
        Some(other) => Err(NgsiError::bad_data(format!("temporalQ.lastN must be a positive integer, got {other}"))),
    }
}

/// Reads a POST Query body; `view` comes from the URL's `format` and `options` (Table 6.3.12-1).
pub fn from_body(
    body: &Map<String, Value>,
    params: &HashMap<String, String>,
    view: TemporalView,
) -> NgsiResult<(QuerySpec, Request)> {
    if let Some(kind) = body.get("type")
        && kind != "Query"
    {
        return Err(NgsiError::bad_data(format!("the body of a query must have type Query, not {kind}")));
    }
    for (member, what) in UNSUPPORTED_MEMBERS {
        if body.contains_key(member) {
            return Err(NgsiError::not_supported(what));
        }
    }
    let temporal = match body.get("temporalQ") {
        Some(Value::Object(t)) => t,
        Some(_) => return Err(NgsiError::bad_data("temporalQ must be a JSON object (clause 5.2.21)")),
        None => return Err(NgsiError::bad_data("a temporal query (temporalQ) is required")),
    };
    let time = TimeQuery::from_params(
        text(temporal, "timerel")?,
        text(temporal, "timeAt")?,
        text(temporal, "endTimeAt")?,
        text(temporal, "timeproperty")?,
    )?;
    let last_n = match last_n(temporal.get("lastN"))? {
        Some(n) => Some(n),
        None => param(params, "lastN").map(parse_last_n).transpose()?,
    };
    crate::query::check_selector_ids(body)?;
    let mut spec = QuerySpec::from_body(body)?;
    spec.local = super::entities::local_param(params)?;
    let request = Request {
        attrs: strings(body.get("attrs"), "attrs")?,
        time,
        last_n,
        datasets: strings(body.get("datasetId"), "datasetId")?,
        view,
        order: super::temporal::order_param(params)?,
        lang: match body.get("lang") {
            None => None,
            Some(Value::String(l)) => Some(crate::lang::LangFilter::parse(l)?),
            Some(_) => return Err(NgsiError::bad_data("lang must be a string")),
        },
        pick: body.get("pick").map(|p| strings(Some(p), "pick")).transpose()?,
        omit: body.get("omit").map(|o| strings(Some(o), "omit")).transpose()?,
        aggregation: None,
    };
    // The TemporalQuery carries the aggregation (clause 5.2.21); the URL may give it too.
    let methods = match temporal.get("aggrMethods") {
        Some(m) => strings(Some(m), "temporalQ.aggrMethods")?,
        None => super::common::list_param(params, "aggrMethods"),
    };
    let period = match text(temporal, "aggrPeriodDuration")? {
        Some(p) => Some(p),
        None => param(params, "aggrPeriodDuration"),
    };
    let request = request.aggregated(methods, period)?;
    Ok((spec, request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::representation::{TemporalFormat, TemporalView};
    use serde_json::json;

    fn view() -> TemporalView {
        TemporalView { format: TemporalFormat::Normalized, sys_attrs: false }
    }

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn reads_a_temporal_query_body() {
        let b = body(json!({
            "type": "Query",
            "entities": [{"type": "Vehicle"}],
            "attrs": ["speed"],
            "temporalQ": {"timerel": "between", "timeAt": "2026-01-01T00:00:00Z",
                          "endTimeAt": "2026-02-01T00:00:00Z", "timeproperty": "observedAt", "lastN": 3},
            "datasetId": ["urn:ngsi-ld:Dataset:a"]
        }));
        let (spec, request) = from_body(&b, &HashMap::new(), view()).unwrap();
        assert_eq!(spec.selectors.len(), 1);
        assert_eq!(request.attrs, vec!["speed"]);
        assert_eq!(request.last_n, Some(3));
        assert_eq!(request.datasets, vec!["urn:ngsi-ld:Dataset:a"]);
        assert!(request.time.is_some());
    }

    #[test]
    fn requires_temporalq_and_refuses_what_is_not_implemented() {
        let missing = body(json!({"type": "Query", "entities": [{"type": "Vehicle"}]}));
        assert!(from_body(&missing, &HashMap::new(), view()).is_err());
        let wrong_type =
            body(json!({"type": "Subscription", "temporalQ": {"timerel": "after", "timeAt": "2026-01-01T00:00:00Z"}}));
        assert!(from_body(&wrong_type, &HashMap::new(), view()).is_err());
        let with_join =
            body(json!({"join": "flat", "temporalQ": {"timerel": "after", "timeAt": "2026-01-01T00:00:00Z"}}));
        let err = from_body(&with_join, &HashMap::new(), view()).unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::OperationNotSupported);
        // A Scope query is read like the GET form's scopeQ (clauses 4.19, 5.7.4.4).
        let with_scope_q =
            body(json!({"scopeQ": "/Ward", "temporalQ": {"timerel": "after", "timeAt": "2026-01-01T00:00:00Z"}}));
        let (spec, _) = from_body(&with_scope_q, &HashMap::new(), view()).unwrap();
        assert_eq!(spec.scope_q.as_deref(), Some("/Ward"));
    }
}
