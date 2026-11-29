//! What a subscription write may ask of the NGSI-LD edition its notifications use (ETSI GS CIM
//! 009 V1.9.1). One validator serves Create and Update Subscription and their Context Source
//! Registration counterparts, and runs on what the write sets, before anything is stored.
//!
//! `jsonldContext` is "the JSON-LD @context to be used when sending a notification" (Table
//! 5.2.12-1, clause 5.8.6), and the core context is implicitly present and last (clause 4.4).
//! Antares Core has one core context, [`CORE_CONTEXT_URL`]. A write whose notification @context
//! would name another edition's core context is refused with BadRequestData, the answer clauses
//! 5.8.1.4 and 5.8.2.4 give for an invalid jsonldContext, instead of being replaced silently by the
//! broker's core context. For edition 1.8 the conflict is shown from frozen bytes
//! (`ld::core_version_check`: both editions are `@protected` and define `attributeCount`,
//! `attributeDetails` and `entityMap` differently); for other editions Antares Core holds no copy
//! and refuses them the same way rather than vouch for the combination.
//!
//! `ngsildConformance` asks for notifications amended to an edition of the specification (Table
//! 5.2.12-1, clauses 5.8.6 and 4.3.6.8). A value that is not `major.minor` breaks the Table
//! 5.2.12-1 restriction: BadRequestData. The edition Antares Core produces needs no amendment and is
//! accepted. Any other edition is OperationNotSupported (clause 5.5.6, "not capable of executing
//! the requested operation"): the clause 4.3.6.8 amendment is not implemented.
//!
//! Subscriptions stored before this check keep what they hold; see docs/DECISION_046_20.md.

use crate::error::{NgsiError, NgsiResult};
use crate::ld::{CORE_CONTEXT_URL, CoreReference, core_reference};
use serde_json::{Map, Value};

/// The NGSI-LD edition of [`CORE_CONTEXT_URL`], in the `major.minor` form of
/// `ngsildConformance`.
pub const EDITION: &str = "1.9";

/// Checks the members a create or a patch sets: `jsonldContext` and `ngsildConformance`. Members
/// it does not set, including ones already stored, are not examined.
pub fn check_write(written: &Map<String, Value>) -> NgsiResult<()> {
    if let Some(url @ Value::String(_)) = written.get("jsonldContext") {
        reject_other_core_edition(url, "jsonldContext")?;
    }
    if let Some(value) = written.get("ngsildConformance") {
        check_conformance(value)?;
    }
    Ok(())
}

/// A create without `jsonldContext` has its notifications use the subscription's own @context
/// (clause 5.8.1.4, "initialized with the @context applicable for the Subscription"), so that
/// @context, as sent in the body or the Link header, must not name another core edition either.
/// With `jsonldContext` set, the request @context only names the subscription's terms and is
/// read as every other request's is.
pub fn check_create_context(request_context: Option<&Value>, written: &Map<String, Value>) -> NgsiResult<()> {
    match (request_context, written.contains_key("jsonldContext")) {
        (Some(context), false) => reject_other_core_edition(context, "the subscription's @context"),
        _ => Ok(()),
    }
}

/// Refuses a @context (one entry or a list) that names another edition's core context.
fn reject_other_core_edition(context: &Value, member: &str) -> NgsiResult<()> {
    let entries: Vec<&Value> = match context {
        Value::Array(items) => items.iter().collect(),
        single => vec![single],
    };
    for iri in entries.into_iter().filter_map(Value::as_str) {
        if let Some(CoreReference::OtherEdition(edition)) = core_reference(iri) {
            return Err(NgsiError::bad_data(format!(
                "{member} names the NGSI-LD core context of edition {edition} ({iri}). Antares Core uses one core \
                 context, {CORE_CONTEXT_URL}, implicitly and last (clause 4.4), and neither combines it with nor \
                 replaces it by another edition's, so this cannot be the @context of the notifications (clauses \
                 5.8.1.4, 5.8.2.4). Name {CORE_CONTEXT_URL} or leave it out."
            )));
        }
    }
    Ok(())
}

fn check_conformance(value: &Value) -> NgsiResult<()> {
    let version = value.as_str().filter(|v| is_major_minor(v)).ok_or_else(|| {
        NgsiError::bad_data("ngsildConformance must be an NGSI-LD version in the form major.minor (Table 5.2.12-1)")
    })?;
    if version == EDITION {
        return Ok(());
    }
    Err(NgsiError::not_supported(&format!(
        "ngsildConformance {version:?} (notifications amended to NGSI-LD {version}, clauses 5.8.6 and 4.3.6.8; \
         Antares Core sends NGSI-LD {EDITION} notifications)"
    )))
}

/// `major.minor`, two non-negative integers without leading zeros.
fn is_major_minor(text: &str) -> bool {
    let Some((major, minor)) = text.split_once('.') else { return false };
    [major, minor].iter().all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && (*part == "0" || !part.starts_with('0'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use serde_json::json;

    fn kind(written: Value) -> Result<(), ErrorKind> {
        check_write(written.as_object().unwrap()).map_err(|e| e.kind)
    }

    #[test]
    fn the_edition_is_the_core_contexts() {
        assert_eq!(core_reference(CORE_CONTEXT_URL), Some(CoreReference::Current));
        assert!(CORE_CONTEXT_URL.ends_with(&format!("-v{EDITION}.jsonld")));
    }

    #[test]
    fn conformance_versions() {
        assert_eq!(kind(json!({"ngsildConformance": EDITION})), Ok(()));
        for older_or_newer in ["1.8", "1.3", "1.10", "2.0"] {
            assert_eq!(
                kind(json!({"ngsildConformance": older_or_newer})),
                Err(ErrorKind::OperationNotSupported),
                "{older_or_newer}"
            );
        }
        for malformed in
            [json!("1"), json!("1.8.1"), json!("01.8"), json!("1.08"), json!("v1.8"), json!(1.8), json!(null)]
        {
            assert_eq!(kind(json!({"ngsildConformance": malformed})), Err(ErrorKind::BadRequestData), "{malformed}");
        }
    }

    #[test]
    fn only_members_the_write_sets_are_checked() {
        let other = "https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.6.jsonld";
        assert_eq!(kind(json!({"jsonldContext": other})), Err(ErrorKind::BadRequestData));
        assert_eq!(kind(json!({"isActive": false})), Ok(()));
        // A list is not a jsonldContext form; the URI check elsewhere refuses it.
        assert_eq!(kind(json!({"jsonldContext": [other]})), Ok(()));
    }

    #[test]
    fn a_create_context_counts_only_without_jsonld_context() {
        let other = json!("https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.5.jsonld");
        let custom = json!("https://contexts.example.invalid/hive.jsonld");
        let check = |context: Value, written: Value| {
            check_create_context(Some(&context), written.as_object().unwrap()).map_err(|e| e.kind)
        };
        assert_eq!(check(other.clone(), json!({})), Err(ErrorKind::BadRequestData), "string form");
        assert_eq!(check(json!([custom, other]), json!({})), Err(ErrorKind::BadRequestData), "in a list");
        assert_eq!(check(json!([{"hive": "https://vocab.example.invalid/hive"}, custom]), json!({})), Ok(()));
        assert_eq!(check(json!(CORE_CONTEXT_URL), json!({})), Ok(()));
        assert_eq!(check(other, json!({"jsonldContext": CORE_CONTEXT_URL})), Ok(()), "names only");
        assert_eq!(check_create_context(None, &Map::new()).map_err(|e| e.kind), Ok(()));
    }
}
