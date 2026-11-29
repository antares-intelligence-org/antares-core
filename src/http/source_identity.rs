//! Retrieve Context Source Identity Information (ETSI GS CIM 009 V1.9.1 clauses 5.15.1, 6.33):
//! `GET /info/sourceIdentity` answers a ContextSourceIdentity (clause 5.2.40), or 501 when the
//! Context Source "is unable to supply identity information about itself" (clause 5.15.1.4).
//!
//! The members come from what the broker already publishes. `id` is its base URL
//! (`ANTARES_BASE_URL`). `contextSourceAlias` is the pseudonym it adds to the Via header when it
//! forwards a request, which clause 6.3.18 calls its "unique Context Source hostAlias (see clause
//! 5.2.40)", so a registration that copies it lets loop detection work. `contextSourceUptime` is
//! measured from the start of the process, `contextSourceTimeAt` is the time of the answer.
//!
//! With a Tenant, clause 5.2.40 says the alias "shall be identifying a specific Tenant", and it has
//! to stay the Via pseudonym. The broker has one alias for all Tenants, so it cannot give a
//! Tenant's identity and answers 501 for any named Tenant rather than an alias that would be wrong.

use super::common::{self, Body, accept, tenant};
use crate::error::{ErrorKind, NgsiError, NgsiResult};
use crate::state::AppState;
use axum::{extract::State, http::HeaderMap, response::Response};
use serde_json::{Value, json};
use std::time::Duration;

pub async fn retrieve(State(state): State<AppState>, headers: HeaderMap) -> NgsiResult<Response> {
    let accept = accept(&headers)?;
    let ctx = common::link_or_core(&state, &headers)?;
    let tenant = tenant(&headers);
    if !tenant.is_empty() {
        return Err(NgsiError::new(
            ErrorKind::NotImplemented,
            format!(
                "the identity of Tenant {tenant} cannot be supplied: its contextSourceAlias would have to identify \
                 the Tenant (clause 5.2.40) and be the Via pseudonym of requests forwarded for it (clause 6.3.18), \
                 and this broker has one alias for all Tenants"
            ),
        ));
    }
    let Value::Object(body) = json!({
        "id": state.base_url,
        "type": "ContextSourceIdentity",
        "contextSourceAlias": state.alias,
        "contextSourceUptime": iso_duration(state.started.elapsed()),
        "contextSourceTimeAt": crate::model::entity::now_timestamp(),
    }) else {
        unreachable!("a JSON object literal")
    };
    Ok(common::respond(&state, &ctx, accept, Body::One(body), &[]))
}

/// A duration in whole seconds as ISO 8601 (IETF RFC 3339 Appendix A: `PT` hours, minutes,
/// seconds), hours not folded into days.
pub fn iso_duration(elapsed: Duration) -> String {
    let s = elapsed.as_secs();
    format!("PT{}H{}M{}S", s / 3600, s % 3600 / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::iso_duration;
    use std::time::Duration;

    #[test]
    fn durations_count_hours_minutes_and_whole_seconds() {
        for (secs, text) in [(0, "PT0H0M0S"), (59, "PT0H0M59S"), (3725, "PT1H2M5S"), (90061, "PT25H1M1S")] {
            assert_eq!(iso_duration(Duration::from_millis(secs * 1000 + 999)), text);
        }
    }
}
