//! The JSON API under `/api` (`docs/react-migration-tasks.md` phase 2).
//!
//! Errors are `{"code": "...", "message": "..."}` with the same status codes as
//! the server-rendered pages. Unsafe requests are protected by a same-origin
//! check and `SameSite=Strict` cookies, not by a CSRF token. The voter rules
//! are the functions the pages call; nothing is decided twice.

mod auth;
mod operate;
#[cfg(test)]
mod operator_tests;
mod public;
mod setup;
#[cfg(test)]
pub(crate) mod tests;
mod types;
mod verify;
mod voter;

use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;
use store::StoreError;

use crate::{AppState, store_error_status, web};

/// An API failure, sent as `{code, message}`.
#[derive(Debug)]
pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
    cookies: Vec<HeaderValue>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
            cookies: Vec::new(),
        }
    }

    pub(crate) fn retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds.max(1));
        self
    }

    /// Sends the `Set-Cookie` values of `headers` with the error.
    pub(crate) fn with_cookies(mut self, headers: &HeaderMap) -> Self {
        self.cookies
            .extend(headers.get_all(header::SET_COOKIE).iter().cloned());
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "code": self.code, "message": self.message });
        let mut response = (self.status, Json(body)).into_response();
        let headers = response.headers_mut();
        if let Some(seconds) = self.retry_after {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        for cookie in self.cookies {
            headers.append(header::SET_COOKIE, cookie);
        }
        response
    }
}

/// Database details are not sent to the browser.
impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        let status = store_error_status(&error);
        match status {
            StatusCode::SERVICE_UNAVAILABLE => {
                Self::new(status, "busy", "The server is busy. Please try again.").retry_after(2)
            }
            StatusCode::INTERNAL_SERVER_ERROR => {
                Self::new(status, "internal", "Something went wrong.")
            }
            StatusCode::CONFLICT => Self::new(status, "conflict", error.to_string()),
            _ => Self::new(status, "invalid", error.to_string()),
        }
    }
}

/// [`Json`] with its refusals in the API's error shape. The message never
/// repeats the body.
pub(crate) struct ApiJson<T>(pub(crate) T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => {
                let status = rejection.status();
                let code = match status {
                    StatusCode::PAYLOAD_TOO_LARGE => "too_large",
                    StatusCode::UNSUPPORTED_MEDIA_TYPE => "not_json",
                    _ => "bad_request",
                };
                Err(ApiError::new(
                    status,
                    code,
                    "The request could not be read.",
                ))
            }
        }
    }
}

/// [`Path`] that answers a malformed id with the API's 404.
pub(crate) struct ApiPath<T>(pub(crate) T);

impl<T, S> FromRequestParts<S> for ApiPath<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(_) => Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "There is no such API.",
            )),
        }
    }
}

/// Refuses unsafe requests that the browser says came from another site.
async fn same_origin(request: Request, next: Next) -> Response {
    if web::is_unsafe(request.method()) && !web::is_same_origin(request.headers()) {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "cross_site",
            "Request refused: cross-site request.",
        )
        .into_response();
    }
    next.run(request).await
}

async fn method_not_allowed() -> ApiError {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "That method is not allowed here.",
    )
}

/// The application's fallback: JSON for anything under `/api`, an empty 404
/// for every other unknown path.
pub(crate) async fn fallback(uri: Uri) -> Response {
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", "There is no such API.").into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// Every `/api` route. Merged into the application outside the CSRF layer.
pub(crate) fn router(state: &AppState) -> Router<AppState> {
    Router::new()
        .merge(public::router())
        .merge(voter::router(state))
        .merge(auth::router(state))
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn(same_origin))
}
