//! HTTP routing for the NGSI-LD API under `/ngsi-ld/v1`.

pub mod batch;
#[cfg(test)]
mod collection_verb_tests;
pub mod common;
#[cfg(test)]
mod concise_api_tests;
#[cfg(test)]
mod context_check_order_tests;
#[cfg(test)]
mod context_ownership_tests;
pub mod contexts;
#[cfg(test)]
mod csource_tests;
pub mod csources;
#[cfg(test)]
mod csubscription_tests;
pub mod csubscriptions;
#[cfg(test)]
mod deletion_notification_tests;
pub mod discovery;
#[cfg(test)]
mod distance_order_tests;
pub mod entities;
#[cfg(test)]
mod entity_deletion_trigger_tests;
#[cfg(test)]
mod entity_map_continuation_tests;
#[cfg(test)]
mod entity_map_count_tests;
#[cfg(test)]
mod entity_map_id_tests;
#[cfg(test)]
mod entity_map_lifecycle_tests;
#[cfg(test)]
mod entity_map_paging_tests;
#[cfg(test)]
mod entity_map_post_tests;
mod entity_map_query;
#[cfg(test)]
mod entity_map_tests;
pub mod entity_maps;
#[cfg(test)]
mod expand_values_tests;
#[cfg(test)]
mod forward_tests;
pub mod geojson;
#[cfg(test)]
mod hosted_context_validation_tests;
#[cfg(test)]
mod id_precedence_tests;
#[cfg(test)]
mod implicit_context_state_tests;
#[cfg(test)]
mod instance_deletion_history_tests;
#[cfg(test)]
mod instance_name_context_tests;
#[cfg(test)]
mod instance_name_expansion_tests;
#[cfg(test)]
mod join_tests;
#[cfg(test)]
mod language_property_deletion_tests;
#[cfg(test)]
mod language_q_tests;
#[cfg(test)]
mod length_required_tests;
#[cfg(test)]
mod linked_q_nested_tests;
#[cfg(test)]
mod linked_q_tests;
#[cfg(test)]
mod list_property_deletion_tests;
#[cfg(test)]
mod list_relationship_deletion_tests;
#[cfg(test)]
mod list_relationship_tests;
#[cfg(test)]
mod notification_admission_tests;
#[cfg(test)]
mod notification_context_tests;
#[cfg(test)]
mod notification_order_tests;
#[cfg(test)]
mod observation_lifecycle_tests;
#[cfg(test)]
mod page_link_tests;
#[cfg(test)]
mod partial_update_instance_tests;
#[cfg(test)]
mod periodic_tests;
#[cfg(test)]
mod projection_tests;
#[cfg(test)]
mod provision_tests;
#[cfg(test)]
mod provision_type_tests;
#[cfg(test)]
mod purge_tests;
#[cfg(test)]
mod q_instance_consistency_tests;
#[cfg(test)]
mod rc_ledger_unit_tests;
pub mod representation;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
mod selector_id_tests;
#[cfg(test)]
mod sibling_history_tests;
pub mod source_identity;
#[cfg(test)]
mod source_identity_tests;
#[cfg(test)]
mod stored_context_tests;
#[cfg(test)]
mod stored_float_tests;
#[cfg(test)]
mod subscription_edition_tests;
#[cfg(test)]
mod subscription_order_tests;
pub mod subscriptions;
pub mod temporal;
#[cfg(test)]
mod temporal_filter_tests;
#[cfg(test)]
mod temporal_linked_q_tests;
mod temporal_query;
#[cfg(test)]
mod temporal_scope_tests;
#[cfg(test)]
mod temporal_values_tests;
#[cfg(test)]
mod tenant_response_tests;
#[cfg(test)]
mod tenant_restart_tests;
#[cfg(test)]
mod update_result_iri_tests;
#[cfg(test)]
mod update_result_link_tests;
#[cfg(test)]
mod value_type_expand_tests;
#[cfg(test)]
mod vocab_deletion_simplified_tests;
#[cfg(test)]
mod write_clock_tests;
#[cfg(test)]
mod write_failure_tests;
#[cfg(test)]
mod write_history_review_tests;
#[cfg(test)]
mod write_history_tests;
#[cfg(test)]
mod write_intent_kinds_tests;
#[cfg(test)]
mod write_intent_tests;
#[cfg(test)]
mod write_intent_upgrade_tests;

use crate::error::NgsiError;
pub use crate::state::AppState;
use crate::store::WriteSession;
use axum::{
    Router,
    body::HttpBody,
    extract::{DefaultBodyLimit, Request, State},
    http::{Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, any, delete, get, patch, post},
};
use serde_json::json;

async fn not_supported(uri: Uri) -> Response {
    NgsiError::not_supported(uri.path()).into_response()
}

async fn not_found(uri: Uri) -> Response {
    NgsiError::not_found(format!("{} is not an NGSI-LD resource", uri.path())).into_response()
}

async fn health(axum::extract::State(state): axum::extract::State<AppState>) -> Response {
    let body = json!({
        "status": "UP",
        "broker": "antares-core",
        "version": env!("CARGO_PKG_VERSION"),
        "commit": option_env!("ANTARES_GIT_COMMIT").unwrap_or("unknown"),
        "durability": state.durability,
        "store": state.store.details(),
        "limits": {
            "defaultLimit": state.limits.default_limit,
            "maxLimit": state.limits.max_limit,
            "maxResponseBytes": state.limits.max_response_bytes,
            "maxBodyBytes": state.limits.max_body_bytes,
            "queryTimeoutMs": state.limits.query_timeout.as_millis() as u64,
            "ldConcurrency": state.limits.ld_concurrency,
            "notifyQueue": state.limits.notify_queue,
        },
        "notifications": {"pending": state.notifier.pending(), "dropped": state.notifier.dropped()},
    });
    (StatusCode::OK, axum::Json(body)).into_response()
}

/// Makes the writes of every mutating request durable before its response leaves. The request
/// runs in its own write session, which records the transactions its writes joined, and
/// `settle` answers for exactly those (`crate::store::session`). Doing it here, once per request,
/// covers every write path.
async fn commit_writes(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let mutating = !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !mutating {
        return next.run(request).await;
    }
    let session = WriteSession::new();
    let response = crate::store::session::scope(session.clone(), next.run(request)).await;
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || store.settle(&session)).await {
        Ok(Ok(())) => response,
        Ok(Err(e)) => {
            tracing::error!(error = %e.detail, "write not acknowledged: commit or data log sync failed");
            e.into_response()
        }
        Err(e) => NgsiError::internal(format!("commit worker failed: {e}")).into_response(),
    }
}

/// Clause 6.3.14: "If the HTTP header "NGSILD-Tenant" is present in the HTTP request, it shall
/// also be present in HTTP response". The value is the Tenant the operation applied to, as
/// `common::tenant` reads it (trimmed), on every response to an NGSI-LD request, errors included.
/// A header that names no Tenant (blank) targets the default Tenant, for which the clause says the
/// header is omitted, so it is not echoed. Paths outside the API (`/health`) are left alone.
async fn answer_with_tenant(request: Request, next: Next) -> Response {
    let tenant = Some(common::tenant(request.headers()))
        .filter(|t| !t.is_empty() && request.uri().path().starts_with("/ngsi-ld/"))
        .and_then(|t| axum::http::HeaderValue::from_str(&t).ok());
    let mut response = next.run(request).await;
    if let Some(value) = tenant {
        response.headers_mut().insert("NGSILD-Tenant", value);
    }
    response
}

/// Clause 6.3.4: for POST, PATCH and PUT the "Content-Length header shall include the length of the
/// request payload body", and its "absence, shall result in just a 411 HTTP status code (without any
/// payload body)" (RFC 9112 6.3 allows 411 even for valid chunked framing). Applied on the NGSI-LD
/// routes to a write that comes without a Content-Length header. On HTTP/1.1, the only version this
/// broker serves, such a request has either a body sent with Transfer-Encoding or no body at all
/// (RFC 9112 6.3); both are answered 411, and `Content-Length: 0` keeps the operation's own answer.
/// A request built in process carries no header; one whose body has a known, non-zero size cannot
/// arrive that way over HTTP/1.1, and is let through. It runs before any handler, so nothing is
/// read or written.
async fn require_content_length(request: Request, next: Next) -> Response {
    let write = matches!(*request.method(), Method::POST | Method::PATCH | Method::PUT);
    let sized = request.body().size_hint().exact().is_some_and(|len| len > 0);
    let undeclared = !request.headers().contains_key(header::CONTENT_LENGTH) && !sized;
    if write && undeclared {
        return StatusCode::LENGTH_REQUIRED.into_response();
    }
    next.run(request).await
}

/// The Content-Length precondition on the methods a route serves. `MethodRouter::route_layer` wraps
/// only those, so a method the route does not allow keeps its 405, as it would without the check;
/// `Router::route_layer` would also wrap that 405 answer.
fn length_checked<S: Clone + Send + Sync + 'static>(routes: MethodRouter<S>) -> MethodRouter<S> {
    routes.route_layer(middleware::from_fn(require_content_length))
}

/// The broker as a service. The specification names collection resources with a trailing slash
/// (`/entities/`, clause 6.4.2; `/temporal/entities/`, 6.18.2) and clients commonly leave it out,
/// so a path ending in `/` is routed as the same path without it.
pub type App = tower::util::MapRequest<Router, fn(Request) -> Request>;

pub fn app(state: AppState) -> App {
    tower::ServiceExt::map_request(router(state), trim_trailing_slash as fn(Request) -> Request)
}

fn trim_trailing_slash(mut request: Request) -> Request {
    if let Some(uri) = without_trailing_slash(request.uri()) {
        *request.uri_mut() = uri;
    }
    request
}

/// The URI with one trailing `/` removed from its path, if the path has one and is not `/`.
fn without_trailing_slash(uri: &Uri) -> Option<Uri> {
    let path = uri.path();
    let trimmed = path.strip_suffix('/').filter(|p| !p.is_empty())?;
    let path_and_query = match uri.query() {
        Some(query) => format!("{trimmed}?{query}"),
        None => trimmed.to_string(),
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(path_and_query.parse().ok()?);
    Uri::from_parts(parts).ok()
}

pub fn router(state: AppState) -> Router {
    let max_body = state.limits.max_body_bytes;
    let api = Router::new()
        .route(
            "/entities",
            length_checked(
                post(entities::create)
                    .get(entities::query)
                    .patch(entities::merge_without_id)
                    .put(entities::replace_without_id)
                    .delete(entities::purge),
            ),
        )
        .route(
            "/entities/{id}",
            length_checked(
                get(entities::retrieve).delete(entities::delete).patch(entities::merge).put(entities::replace),
            ),
        )
        .route("/entities/{id}/attrs", length_checked(post(entities::append).patch(entities::update)))
        .route(
            "/entities/{id}/attrs/{attr}",
            length_checked(
                axum::routing::patch(entities::patch_attribute)
                    .put(entities::put_attribute)
                    .delete(entities::delete_attribute),
            ),
        )
        .route("/entityOperations/create", length_checked(post(batch::create)))
        .route("/entityOperations/upsert", length_checked(post(batch::upsert)))
        .route("/entityOperations/update", length_checked(post(batch::update)))
        .route("/entityOperations/merge", length_checked(post(batch::merge)))
        .route("/entityOperations/delete", length_checked(post(batch::delete)))
        .route("/entityOperations/query", length_checked(post(batch::query)))
        .route("/entityMaps", length_checked(get(entity_maps::create).post(entity_maps::create_post)))
        .route(
            "/entityMaps/{id}",
            length_checked(get(entity_maps::retrieve).patch(entity_maps::update).delete(entity_maps::delete)),
        )
        .route("/subscriptions", length_checked(post(subscriptions::create).get(subscriptions::list)))
        .route(
            "/subscriptions/{id}",
            length_checked(get(subscriptions::retrieve).patch(subscriptions::update).delete(subscriptions::delete)),
        )
        .route("/types", get(discovery::types))
        .route("/types/{type}", get(discovery::type_info))
        .route("/attributes", get(discovery::attributes))
        .route("/attributes/{attr}", get(discovery::attribute_info))
        .route("/jsonldContexts", length_checked(get(contexts::list).post(contexts::add)))
        .route("/jsonldContexts/{id}", get(contexts::serve).delete(contexts::delete))
        .route("/temporal/entities", length_checked(post(temporal::upsert).get(temporal::query)))
        .route("/temporal/entities/{id}", get(temporal::retrieve).delete(temporal::delete))
        .route("/temporal/entities/{id}/attrs", length_checked(post(temporal::append)))
        .route("/temporal/entities/{id}/attrs/{attr}", delete(temporal::delete_attribute))
        .route(
            "/temporal/entities/{id}/attrs/{attr}/{instance}",
            length_checked(patch(temporal::patch_instance).delete(temporal::delete_instance)),
        )
        .route("/temporal/entityOperations/query", length_checked(post(temporal::query_post)))
        .route("/temporal/entityMaps", length_checked(get(entity_maps::temporal).post(entity_maps::temporal)))
        .route("/csourceRegistrations", length_checked(post(csources::create).get(csources::query)))
        .route(
            "/csourceRegistrations/{id}",
            length_checked(get(csources::retrieve).patch(csources::update).delete(csources::delete)),
        )
        .route("/csourceSubscriptions", length_checked(post(csubscriptions::create).get(csubscriptions::list)))
        .route(
            "/csourceSubscriptions/{id}",
            length_checked(get(csubscriptions::retrieve).patch(csubscriptions::update).delete(csubscriptions::delete)),
        )
        .route("/info/sourceIdentity", get(source_identity::retrieve))
        .route("/info/{*rest}", any(not_supported));
    Router::new()
        .nest("/ngsi-ld/v1", api)
        .route("/q/health", get(health))
        .route("/health", get(health))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(max_body))
        .layer(middleware::from_fn_with_state(state.clone(), commit_writes))
        .layer(middleware::from_fn(answer_with_tenant))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::without_trailing_slash;
    use axum::http::Uri;

    #[test]
    fn a_trailing_slash_is_routed_as_the_path_without_it() {
        let trim = |s: &str| without_trailing_slash(&s.parse::<Uri>().unwrap()).map(|u| u.to_string());
        assert_eq!(trim("/ngsi-ld/v1/entities/").as_deref(), Some("/ngsi-ld/v1/entities"));
        assert_eq!(
            trim("/ngsi-ld/v1/entities/?type=A&limit=2").as_deref(),
            Some("/ngsi-ld/v1/entities?type=A&limit=2")
        );
        assert_eq!(trim("/ngsi-ld/v1/entities"), None);
        assert_eq!(trim("/"), None);
    }
}
