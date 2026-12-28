//! What can go wrong, said so that the person at the other end can do something about it.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Clone, Debug)]
pub struct Fault {
    pub status: StatusCode,
    /// For programs. The text is for people.
    pub code: &'static str,
    pub text: String,
}

pub type Answer<T> = Result<T, Fault>;

impl Fault {
    pub fn new(status: StatusCode, code: &'static str, text: impl Into<String>) -> Self {
        Self { status, code, text: text.into() }
    }
    pub fn wrong(text: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "wrong", text)
    }
    pub fn gone(text: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "gone", text)
    }
    pub fn conflict(code: &'static str, text: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, text)
    }
    pub fn stranger() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "stranger", "This device does not belong to an office.")
    }
}

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "code": self.code, "text": self.text }))).into_response()
    }
}

/// The disk is full, a file is damaged: nothing that somebody at a desk could help with.
impl<E: Into<anyhow::Error>> From<E> for Fault {
    fn from(e: E) -> Self {
        tracing::error!("{:#}", e.into());
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "broken", "Something is broken here. It is not your fault.")
    }
}
