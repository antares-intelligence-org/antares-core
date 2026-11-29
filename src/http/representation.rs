//! The `format` and `options` parameters of retrieval operations: Table 6.3.7-1 for entities,
//! Table 6.3.12-1 for temporal evolution, clause 6.3.11 for `sysAttrs`.
//!
//! Both tables make `options` the deprecated alternative to `format`; when both are present,
//! `format` takes precedence (stated by Table 6.3.12-1 and applied to entities the same way). A
//! value neither table defines is answered with InvalidRequest (clause 6.3.20).

use crate::error::{NgsiError, NgsiResult};

const ENTITY_FORMATS: [&str; 4] = ["normalized", "concise", "simplified", "keyValues"];
const TEMPORAL_FORMATS: [&str; 2] = ["temporalValues", "aggregatedValues"];
const SYS_ATTRS: &str = "sysAttrs";

fn tokens(options: Option<&str>) -> Vec<&str> {
    options.map(|o| o.split(',').map(str::trim).filter(|t| !t.is_empty()).collect()).unwrap_or_default()
}

fn invalid(what: &str, value: &str, allowed: &[&str]) -> NgsiError {
    NgsiError::invalid_request(format!("{what} {value:?} is not supported here; allowed: {}", allowed.join(", ")))
}

/// How entities are represented (Table 6.3.7-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityFormat {
    Normalized,
    Concise,
    Simplified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityView {
    pub format: EntityFormat,
    pub sys_attrs: bool,
}

fn entity_format(token: &str) -> EntityFormat {
    match token {
        "concise" => EntityFormat::Concise,
        "simplified" | "keyValues" => EntityFormat::Simplified,
        _ => EntityFormat::Normalized,
    }
}

/// Reads `format` and `options` for Retrieve Entity, Query Entities and its POST form.
pub fn entity_view(options: Option<&str>, format: Option<&str>) -> NgsiResult<EntityView> {
    let mut allowed = ENTITY_FORMATS.to_vec();
    allowed.push(SYS_ATTRS);
    let tokens = tokens(options);
    if let Some(bad) = tokens.iter().find(|t| !allowed.contains(t)) {
        return Err(invalid("options value", bad, &allowed));
    }
    if let Some(f) = format
        && !ENTITY_FORMATS.contains(&f)
    {
        return Err(invalid("format", f, &ENTITY_FORMATS));
    }
    let from_options = tokens.iter().copied().filter(|t| *t != SYS_ATTRS).map(entity_format);
    let chosen = format.map(entity_format).or_else(|| {
        // Without format, a non-normalized keyword in options decides (normalized is the default).
        from_options.clone().find(|f| *f != EntityFormat::Normalized).or_else(|| from_options.clone().next())
    });
    Ok(EntityView { format: chosen.unwrap_or(EntityFormat::Normalized), sys_attrs: tokens.contains(&SYS_ATTRS) })
}

/// How a temporal evolution is represented (Table 6.3.12-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporalFormat {
    Normalized,
    TemporalValues,
    AggregatedValues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemporalView {
    pub format: TemporalFormat,
    pub sys_attrs: bool,
}

fn temporal_format(token: &str) -> TemporalFormat {
    match token {
        "temporalValues" => TemporalFormat::TemporalValues,
        _ => TemporalFormat::AggregatedValues,
    }
}

/// Reads `format` and `options` for Retrieve and Query Temporal Evolution, GET and POST.
pub fn temporal_view(options: Option<&str>, format: Option<&str>) -> NgsiResult<TemporalView> {
    let mut allowed = TEMPORAL_FORMATS.to_vec();
    allowed.push(SYS_ATTRS);
    let tokens = tokens(options);
    if let Some(bad) = tokens.iter().find(|t| !allowed.contains(t)) {
        return Err(invalid("options value", bad, &allowed));
    }
    if let Some(f) = format
        && !TEMPORAL_FORMATS.contains(&f)
    {
        return Err(invalid("format", f, &TEMPORAL_FORMATS));
    }
    let in_options: Vec<&str> = tokens.iter().copied().filter(|t| TEMPORAL_FORMATS.contains(t)).collect();
    if format.is_none() && in_options.contains(&"temporalValues") && in_options.contains(&"aggregatedValues") {
        return Err(NgsiError::invalid_request(
            "options may contain only one of temporalValues and aggregatedValues (Table 6.3.12-1)",
        ));
    }
    let chosen = format.or(in_options.first().copied()).map(temporal_format);
    Ok(TemporalView { format: chosen.unwrap_or(TemporalFormat::Normalized), sys_attrs: tokens.contains(&SYS_ATTRS) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_format_takes_precedence_over_options() {
        let v = entity_view(Some("normalized,sysAttrs"), Some("keyValues")).unwrap();
        assert_eq!(v, EntityView { format: EntityFormat::Simplified, sys_attrs: true });
        let v = entity_view(Some("keyValues"), Some("normalized")).unwrap();
        assert_eq!(v.format, EntityFormat::Normalized);
        assert_eq!(entity_view(Some("keyValues"), None).unwrap().format, EntityFormat::Simplified);
        assert_eq!(entity_view(None, None).unwrap().format, EntityFormat::Normalized);
        assert_eq!(
            entity_view(Some("sysAttrs"), None).unwrap(),
            EntityView { format: EntityFormat::Normalized, sys_attrs: true }
        );
    }

    #[test]
    fn unknown_entity_values_are_invalid_requests() {
        for (options, format) in
            [(None, Some("invalidFormat")), (Some("invalidOptions"), None), (Some("keyValues,x"), None)]
        {
            let err = entity_view(options, format).unwrap_err();
            assert_eq!(err.kind, crate::error::ErrorKind::InvalidRequest, "{options:?} {format:?}");
        }
        // A temporal keyword is not an entity representation.
        assert!(entity_view(Some("temporalValues"), None).is_err());
    }

    #[test]
    fn temporal_format_takes_precedence_and_options_hold_one_keyword() {
        let v = temporal_view(Some("aggregatedValues,sysAttrs"), Some("temporalValues")).unwrap();
        assert_eq!(v, TemporalView { format: TemporalFormat::TemporalValues, sys_attrs: true });
        assert_eq!(temporal_view(Some("temporalValues"), None).unwrap().format, TemporalFormat::TemporalValues);
        assert_eq!(temporal_view(None, None).unwrap().format, TemporalFormat::Normalized);
        assert!(temporal_view(Some("temporalValues,aggregatedValues"), None).is_err());
        assert!(temporal_view(Some("temporalValues,aggregatedValues"), Some("temporalValues")).is_ok());
        assert!(temporal_view(None, Some("keyValues")).is_err(), "Table 6.3.12-1 lists two formats");
        assert!(temporal_view(Some("temporalValues,invalidOptions"), None).is_err());
    }
}
