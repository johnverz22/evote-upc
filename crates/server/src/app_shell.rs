//! The React app: its page and its hashed files.
//!
//! Every screen is the same `index.html`; the browser router picks what to
//! show. `/static/` holds the hashed build files with long caching.

use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

const NOT_BUILT: &str = "The app is not built into this server. \
                         Run ./scripts/build-frontend.sh, then build the server again.";

pub(crate) fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/", get(page))
        .route("/results", get(page))
        .route("/display", get(page))
        .route("/operator", get(page))
        .route("/operator/", get(page))
        .route("/operator/{*path}", get(page))
        .route("/static/{*path}", get(file))
}

/// Every app route is the same page; the browser picks the screen.
async fn page() -> Response {
    match web_assets::app_file("index.html") {
        Some(page) => ([(header::CONTENT_TYPE, page.content_type)], page.body).into_response(),
        None => (StatusCode::SERVICE_UNAVAILABLE, NOT_BUILT).into_response(),
    }
}

async fn file(Path(path): Path<String>) -> Response {
    let Some(file) = web_assets::app_file(&format!("static/{path}")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, file.content_type),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        file.body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request, middleware};
    use tower::ServiceExt;

    use super::*;

    async fn fetch(uri: &str) -> Response {
        let app: Router = router().layer(middleware::from_fn(crate::security_headers));
        app.oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn app_routes_answer_with_the_page_or_say_it_is_not_built() {
        for uri in ["/", "/results", "/display", "/operator", "/operator/run"] {
            let response = fetch(uri).await;
            // A debug build without frontend/dist answers 503; a built one 200.
            assert!(
                response.status() == StatusCode::OK
                    || response.status() == StatusCode::SERVICE_UNAVAILABLE,
                "{uri}: {}",
                response.status()
            );
        }
    }
}
