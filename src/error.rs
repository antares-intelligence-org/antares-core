//! NGSI-LD errors rendered as RFC 7807 ProblemDetails, with the error type URIs, titles and
//! status codes that Scorpio returns for the same conditions.

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

const ERRORS: &str = "https://uri.etsi.org/ngsi-ld/errors/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidRequest,
    BadRequestData,
    AlreadyExists,
    ResourceNotFound,
    OperationNotSupported,
    LdContextNotAvailable,
    TooManyResults,
    TooComplexQuery,
    UnsupportedMediaType,
    NotAcceptable,
    InternalError,
    /// The operation conflicts with the current state of the system (clause 5.5.2).
    Conflict,
    /// HTTP errors of distributed operations (clause 6.3.17) that have no NGSI-LD error type:
    /// their ProblemDetails type is `about:blank` (IETF RFC 9457).
    BadGateway,
    GatewayTimeout,
    LoopDetected,
    /// A Context Source that cannot supply its identity (clause 5.15.1.4, 501 in Table
    /// 6.33.3.1-1). V1.9.1 names the error NotImplemented but gives it no type URI, so its
    /// ProblemDetails type is `about:blank`, like the HTTP errors above.
    NotImplemented,
}

impl ErrorKind {
    fn parts(self) -> (&'static str, &'static str, StatusCode) {
        match self {
            Self::InvalidRequest => ("InvalidRequest", "Invalid request.", StatusCode::BAD_REQUEST),
            Self::BadRequestData => ("BadRequestData", "Bad Request Data.", StatusCode::BAD_REQUEST),
            Self::AlreadyExists => ("AlreadyExists", "Already exists.", StatusCode::CONFLICT),
            Self::ResourceNotFound => ("ResourceNotFound", "Resource not found.", StatusCode::NOT_FOUND),
            Self::OperationNotSupported => {
                ("OperationNotSupported", "Operation not supported.", StatusCode::UNPROCESSABLE_ENTITY)
            }
            Self::LdContextNotAvailable => {
                ("LdContextNotAvailable", "LD context not available.", StatusCode::GATEWAY_TIMEOUT)
            }
            Self::TooManyResults => ("TooManyResults", "Too many results.", StatusCode::FORBIDDEN),
            Self::TooComplexQuery => ("TooComplexQuery", "Too complex query.", StatusCode::FORBIDDEN),
            Self::UnsupportedMediaType => {
                ("InvalidRequest", "Unsupported media type.", StatusCode::UNSUPPORTED_MEDIA_TYPE)
            }
            Self::NotAcceptable => ("NotAcceptable", "Not acceptable.", StatusCode::NOT_ACCEPTABLE),
            Self::InternalError => ("InternalError", "Internal error.", StatusCode::INTERNAL_SERVER_ERROR),
            Self::Conflict => ("Conflict", "Conflict.", StatusCode::CONFLICT),
            Self::BadGateway => ("", "Bad Gateway", StatusCode::BAD_GATEWAY),
            Self::GatewayTimeout => ("", "Gateway Timeout", StatusCode::GATEWAY_TIMEOUT),
            Self::LoopDetected => ("", "Loop Detected", StatusCode::LOOP_DETECTED),
            Self::NotImplemented => ("", "Not Implemented", StatusCode::NOT_IMPLEMENTED),
        }
    }

    pub fn status(self) -> StatusCode {
        self.parts().2
    }
}

#[derive(Debug, Clone)]
pub struct NgsiError {
    pub kind: ErrorKind,
    pub detail: String,
    pub instance: Option<String>,
}

pub type NgsiResult<T> = Result<T, NgsiError>;

impl NgsiError {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into(), instance: None }
    }

    pub fn with_instance(self, instance: impl Into<String>) -> Self {
        Self { instance: Some(instance.into()), ..self }
    }

    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidRequest, detail)
    }

    pub fn bad_data(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::BadRequestData, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::ResourceNotFound, detail)
    }

    pub fn already_exists(id: &str) -> Self {
        Self::new(ErrorKind::AlreadyExists, format!("{id} already exists")).with_instance(id)
    }

    pub fn entity_not_found(id: &str) -> Self {
        Self::not_found(format!("{id} was not found")).with_instance(id)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::InternalError, detail)
    }

    /// A known NGSI-LD operation or option this implementation cannot execute: OperationNotSupported
    /// (clause 5.5.6, 422 in Table 6.3.2-1). V1.9.1 has no general NotImplemented error.
    pub fn not_supported(what: &str) -> Self {
        Self::new(ErrorKind::OperationNotSupported, format!("{what} is not supported by Antares Core"))
    }

    /// The ProblemDetails body.
    pub fn to_json(&self) -> Value {
        let (name, title, status) = self.kind.parts();
        let kind = match name {
            "" => "about:blank".to_string(),
            name => format!("{ERRORS}{name}"),
        };
        let mut body = json!({
            "type": kind,
            "title": title,
            "detail": self.detail,
        });
        if let (Some(instance), Some(map)) = (&self.instance, body.as_object_mut()) {
            map.insert("instanceId".into(), Value::String(instance.clone()));
        }
        if let Some(map) = body.as_object_mut() {
            map.insert("status".into(), json!(status.as_u16()));
        }
        body
    }

    pub fn status(&self) -> StatusCode {
        self.kind.status()
    }
}

impl std::fmt::Display for NgsiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

impl IntoResponse for NgsiError {
    fn into_response(self) -> Response {
        let status = self.status();
        // Clause 6.3.4: 415 carries no body; 406 lists the available representations.
        match self.kind {
            ErrorKind::UnsupportedMediaType => return status.into_response(),
            ErrorKind::NotAcceptable => {
                let body = json!(["application/json", "application/ld+json"]).to_string();
                return (status, [(header::CONTENT_TYPE, "application/json")], body).into_response();
            }
            _ => {}
        }
        // A deliberate 501 (clause 5.15.1.4) is an answer, not a failure of the broker.
        if status.is_server_error() && !matches!(self.kind, ErrorKind::NotImplemented) {
            tracing::error!(error = %self, "request failed");
        }
        (status, [(header::CONTENT_TYPE, "application/json")], self.to_json().to_string()).into_response()
    }
}
