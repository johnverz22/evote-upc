//! `axum` routes, templates, SSE, authentication and the session controller.
//!
//! See `docs/software-plan.md` sections 7 and 10.

use axum::{Router, routing::get};

/// Builds the application router.
pub fn app() -> Router {
    Router::new().route("/health", get(|| async { "ok" }))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request, http::StatusCode};
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_responds_ok() {
        let request = Request::get("/health").body(Body::empty()).unwrap();
        let response = super::app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
