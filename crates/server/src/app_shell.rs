//! The React app: its page under `/app` and its hashed files under `/static/`.
//! The app moves to `/` when the old pages are removed (task T7.1).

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
        .route("/app", get(page))
        .route("/app/", get(page))
        .route("/app/{*path}", get(page))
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
        let expected = if web_assets::app_file("index.html").is_some() {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        for uri in ["/app", "/app/", "/app/operator/live"] {
            let response = fetch(uri).await;
            assert_eq!(response.status(), expected, "{uri}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }

    #[tokio::test]
    async fn a_missing_file_is_not_cached() {
        let response = fetch("/static/no-such-file.js").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }

    /// Checks a real file when the app was built before the tests.
    #[tokio::test]
    async fn a_file_the_page_names_is_served_for_long_caching() {
        let Some(page) = web_assets::app_file("index.html") else {
            return;
        };
        let html = std::str::from_utf8(page.body).unwrap();
        let start = html.find("/static/").unwrap();
        let uri = html[start..].split('"').next().unwrap();
        let response = fetch(uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert!(
            response.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
    }
}
