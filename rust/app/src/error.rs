use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(crate) struct Error(StatusCode, String);

impl Error {
    /// The client-facing message; never carries internal detail.
    pub(crate) fn message(&self) -> &str {
        &self.1
    }
    pub(crate) fn is_unauthenticated(&self) -> bool {
        self.0 == StatusCode::UNAUTHORIZED
    }
    pub(crate) fn is_client_error(&self) -> bool {
        self.0.is_client_error()
    }
    pub(crate) fn is_conflict(&self) -> bool {
        self.0 == StatusCode::CONFLICT
    }
    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }
    pub(crate) fn unauthenticated() -> Self {
        Self(StatusCode::UNAUTHORIZED, "Sign in to continue".into())
    }
    pub(crate) fn forbidden() -> Self {
        Self(StatusCode::FORBIDDEN, "Permission denied".into())
    }
    pub(crate) fn missing() -> Self {
        Self(StatusCode::NOT_FOUND, "Not found".into())
    }
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, message.into())
    }
    pub(crate) fn upstream(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_GATEWAY, message.into())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

impl<E> From<E> for Error
where
    E: Into<anyhow::Error>,
{
    fn from(error: E) -> Self {
        let error = error.into();
        tracing::error!(error = %error, "request failed");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The server could not finish the request".into(),
        )
    }
}
