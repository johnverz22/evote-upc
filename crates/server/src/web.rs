//! Web base: page rendering, cookie settings and CSRF protection.
//!
//! See `docs/design-specification.md` section 16. Cookies are HttpOnly and
//! SameSite=Strict, with `Secure` added when HTTPS is switched on (M8.6). CSRF
//! uses a double-submit token: a random value in a cookie that every unsafe
//! request must echo in the `X-CSRF-Token` header (`htmx`) or in a `csrf` form
//! field, together with a same-origin check on `Origin` and `Sec-Fetch-Site`.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};

use super::escape_html;

/// Name of the CSRF cookie.
const CSRF_COOKIE: &str = "evote_csrf";
/// Header that `htmx` requests use to send the token.
const CSRF_HEADER: &str = "x-csrf-token";
const TOKEN_BYTES: usize = 32;
const MAX_FORM_BYTES: usize = 4 * 1024 * 1024;
/// The submit endpoint takes the CSRF token, a 32-character code and a sealed
/// payload of 608 hex characters, about 750 bytes (M6 decision 4).
const MAX_SUBMIT_BYTES: usize = 1024;
const MAX_HTML_BYTES: usize = 8 * 1024 * 1024;
/// Set to true when HTTPS is on (M8.6).
const COOKIES_SECURE: bool = false;

/// Builds a `Set-Cookie` header value with the project's cookie settings.
pub(crate) fn set_cookie_header(name: &str, value: &str) -> Option<HeaderValue> {
    HeaderValue::from_str(&cookie(name, value, COOKIES_SECURE)).ok()
}

/// Builds a `Set-Cookie` header value that clears a cookie immediately.
pub(crate) fn clear_cookie_header(name: &str) -> Option<HeaderValue> {
    let mut header = cookie(name, "", COOKIES_SECURE);
    header.push_str("; Max-Age=0");
    HeaderValue::from_str(&header).ok()
}
fn cookie(name: &str, value: &str, secure: bool) -> String {
    let mut cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Density class for `<body>`: operator pages get the desktop console sizing,
/// everything else keeps the large voter sizing (`web-assets/styles/app.src.css`).
fn ui_class(path: &str) -> &'static str {
    if path == "/operator" || path.starts_with("/operator/") {
        "ui-operator"
    } else {
        "ui-voter"
    }
}

/// Renders `content` inside the embedded base template.
///
/// Only the template parts around the content are substituted, so the content
/// is never searched for placeholders. The `{{csrf}}` and `{{ui}}`
/// placeholders are filled by the CSRF middleware, which knows the route.
pub(crate) fn page(title: &str, content: &str) -> Html<String> {
    page_with_nav(title, "", content)
}

/// Like [`page`], with navigation markup placed before `<main>`.
pub(crate) fn page_with_nav(title: &str, nav: &str, content: &str) -> Html<String> {
    let template = web_assets::template("base.html").unwrap_or("{{content}}");
    let (before, after) = template.split_once("{{content}}").unwrap_or((template, ""));
    let before = before
        .replace("{{nav}}", nav)
        .replace("{{title}}", &escape_html(title));
    Html(format!("{before}{content}{after}"))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

pub(crate) fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("the operating system random source is available");
    hex(&bytes)
}

/// A token is accepted only in the exact format the server issues, so a
/// forged cookie can never put markup into a page.
pub(crate) fn is_valid_token(token: &str) -> bool {
    token.len() == TOKEN_BYTES * 2
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn tokens_match(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub(crate) fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then(|| value.to_owned())
        })
}

pub(crate) fn is_unsafe(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Refuses requests that the browser says came from another site.
pub(crate) fn is_same_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return matches!(site.to_str(), Ok("same-origin" | "none"));
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = origin.to_str().ok();
    match (origin, host) {
        (Some(origin), Some(host)) => {
            origin
                .strip_prefix("http://")
                .or_else(|| origin.strip_prefix("https://"))
                == Some(host)
        }
        _ => false,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Reads the `csrf` field from a buffered form body.
fn form_token(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let content_type = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    if content_type.starts_with("application/x-www-form-urlencoded") {
        let text = std::str::from_utf8(body).ok()?;
        text.split('&')
            .find_map(|pair| pair.strip_prefix("csrf="))
            .map(str::to_owned)
    } else if content_type.starts_with("multipart/form-data") {
        let marker = b"name=\"csrf\"\r\n\r\n";
        let start = find_subslice(body, marker)? + marker.len();
        let length = find_subslice(&body[start..], b"\r\n")?;
        String::from_utf8(body[start..start + length].to_vec()).ok()
    } else {
        None
    }
}

/// Fills the `{{csrf}}` placeholder and adds the hidden token field to every
/// `<form method=post ...>`. A post form written another way gets no token and
/// is refused, so a mistake fails closed.
fn inject_token(html: &str, token: &str) -> String {
    let html = html.replace("{{csrf}}", token);
    let field = format!("<input type=hidden name=csrf value={token}>");
    let mut out = String::with_capacity(html.len() + field.len() * 4);
    let mut rest = html.as_str();
    while let Some(start) = ["<form method=post", "<form method=\"post\""]
        .iter()
        .filter_map(|pattern| rest.find(pattern))
        .min()
    {
        let Some(offset) = rest[start..].find('>') else {
            break;
        };
        let end = start + offset + 1;
        out.push_str(&rest[..end]);
        out.push_str(&field);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn refused(message: &'static str) -> Response {
    (StatusCode::FORBIDDEN, message).into_response()
}

/// CSRF protection and the CSRF cookie. Unsafe requests need a same-origin
/// source and a token equal to the cookie; HTML responses receive the token.
pub(crate) async fn csrf(mut request: Request, next: Next) -> Response {
    let cookie_token = cookie_value(request.headers(), CSRF_COOKIE).filter(|t| is_valid_token(t));
    let token = cookie_token.clone().unwrap_or_else(new_token);
    let ui = ui_class(request.uri().path());

    if is_unsafe(request.method()) {
        if !is_same_origin(request.headers()) {
            return refused("Request refused: cross-site request");
        }
        let Some(expected) = cookie_token.as_deref() else {
            return refused("Request refused: missing CSRF cookie");
        };
        let header_token = request
            .headers()
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let submitted = match header_token {
            Some(submitted) => Some(submitted),
            None => {
                let (parts, body) = request.into_parts();
                let limit = if parts.uri.path() == "/vote/submit" {
                    MAX_SUBMIT_BYTES
                } else {
                    MAX_FORM_BYTES
                };
                let Ok(bytes) = to_bytes(body, limit).await else {
                    return (StatusCode::PAYLOAD_TOO_LARGE, "Request body too large")
                        .into_response();
                };
                let found = form_token(&parts.headers, &bytes);
                request = Request::from_parts(parts, Body::from(bytes));
                found
            }
        };
        if !submitted.is_some_and(|submitted| tokens_match(&submitted, expected)) {
            return refused("Request refused: missing or invalid CSRF token");
        }
    }

    let mut response = next.run(request).await;

    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if is_html {
        let (mut parts, body) = response.into_parts();
        let Ok(bytes) = to_bytes(body, MAX_HTML_BYTES).await else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let html = inject_token(&String::from_utf8_lossy(&bytes), &token);
        // Match the whole tag start: page text is escaped, so a title or name
        // that spells `{{ui}}` can never stand in for the placeholder.
        let html = html.replacen(
            "<body class=\"{{ui}}\"",
            &format!("<body class=\"{ui}\""),
            1,
        );
        parts.headers.remove(header::CONTENT_LENGTH);
        response = Response::from_parts(parts, Body::from(html));
    }

    if cookie_token.is_none()
        && let Ok(value) = HeaderValue::from_str(&cookie(CSRF_COOKIE, &token, COOKIES_SECURE))
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
        middleware,
        routing::{get, post},
    };
    use tower::ServiceExt;

    use super::{
        CSRF_COOKIE, CSRF_HEADER, cookie, csrf, form_token, inject_token, is_valid_token, page,
        ui_class,
    };

    fn token() -> String {
        "ab".repeat(32)
    }

    fn router() -> Router {
        Router::new()
            .route(
                "/form",
                get(|| async { page("Test <page>", "<form method=post action=\"/echo\"></form>") }),
            )
            .route(
                "/operator/form",
                get(|| async { page("Operator", "<p>console</p>") }),
            )
            .route("/echo", post(|body: String| async move { body }))
            .layer(middleware::from_fn(csrf))
    }

    fn cookie_header() -> String {
        format!("{CSRF_COOKIE}={}", token())
    }

    async fn send(request: Request<Body>) -> axum::response::Response {
        router().oneshot(request).await.unwrap()
    }

    async fn text(response: axum::response::Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn cookie_is_http_only_same_site_strict_and_secure_on_request() {
        let plain = cookie("n", "v", false);
        assert!(plain.contains("HttpOnly") && plain.contains("SameSite=Strict"));
        assert!(!plain.contains("Secure"));
        assert!(cookie("n", "v", true).contains("; Secure"));
    }

    #[test]
    fn only_well_formed_tokens_are_valid() {
        assert!(is_valid_token(&token()));
        assert!(!is_valid_token("short"));
        assert!(!is_valid_token(&"<".repeat(64)));
        assert!(!is_valid_token(&"AB".repeat(32)));
    }

    #[test]
    fn inject_fills_placeholder_and_form_fields() {
        let html = inject_token(
            "<body hx-headers='{{csrf}}'><form method=post action=\"/a\"><button></button></form>\
             <form method=\"post\"></form><form method=get></form>",
            "T",
        );
        assert!(!html.contains("{{csrf}}"));
        assert_eq!(html.matches("name=csrf value=T").count(), 2);
        assert!(html.contains("<form method=post action=\"/a\"><input type=hidden name=csrf"));
    }

    #[test]
    fn form_token_reads_urlencoded_and_multipart_bodies() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        assert_eq!(
            form_token(&headers, b"a=1&csrf=tok&b=2").as_deref(),
            Some("tok")
        );
        headers.insert(
            header::CONTENT_TYPE,
            "multipart/form-data; boundary=x".parse().unwrap(),
        );
        let body = b"--x\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\ntok\r\n--x--\r\n";
        assert_eq!(form_token(&headers, body).as_deref(), Some("tok"));
        assert_eq!(form_token(&headers, b"nothing here"), None);
    }

    #[tokio::test]
    async fn first_visit_sets_cookie_and_page_carries_the_token() {
        let response = send(Request::get("/form").body(Body::empty()).unwrap()).await;
        let set_cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(set_cookie.starts_with(&format!("{CSRF_COOKIE}=")));
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
        let issued = set_cookie
            .split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned();
        assert!(is_valid_token(&issued));
        let html = text(response).await;
        assert!(html.contains(&format!("name=csrf value={issued}")));
        assert!(html.contains(&format!("\"X-CSRF-Token\":\"{issued}\"")));
        assert!(html.contains("Test &lt;page&gt;"));
        assert!(!html.contains("{{"));
    }

    #[test]
    fn operator_routes_get_the_operator_density_and_everything_else_the_voter_one() {
        for path in [
            "/operator",
            "/operator/login",
            "/operator/elections/1/console",
        ] {
            assert_eq!(ui_class(path), "ui-operator", "{path}");
        }
        for path in [
            "/",
            "/vote",
            "/results",
            "/display",
            "/operatorish",
            "/operators/x",
        ] {
            assert_eq!(ui_class(path), "ui-voter", "{path}");
        }
    }

    #[tokio::test]
    async fn the_body_class_follows_the_route_and_no_placeholder_is_left() {
        for (path, class) in [("/form", "ui-voter"), ("/operator/form", "ui-operator")] {
            let html = text(send(Request::get(path).body(Body::empty()).unwrap()).await).await;
            assert!(
                html.contains(&format!("<body class=\"{class}\" ")),
                "{path}: {html}"
            );
            assert!(!html.contains("{{"), "{path}");
        }
    }

    #[tokio::test]
    async fn existing_cookie_is_reused_without_a_new_one() {
        let request = Request::get("/form")
            .header(header::COOKIE, cookie_header())
            .body(Body::empty())
            .unwrap();
        let response = send(request).await;
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert!(text(response).await.contains(&token()));
    }

    #[tokio::test]
    async fn post_without_cookie_or_token_is_refused() {
        let request = Request::post("/echo").body(Body::from("x")).unwrap();
        assert_eq!(send(request).await.status(), StatusCode::FORBIDDEN);

        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("a=1"))
            .unwrap();
        assert_eq!(send(request).await.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn post_with_matching_header_token_passes() {
        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(CSRF_HEADER, token())
            .body(Body::from("hello"))
            .unwrap();
        let response = send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(text(response).await, "hello");
    }

    #[tokio::test]
    async fn post_with_form_field_token_passes_and_body_is_intact() {
        let body = format!("a=1&csrf={}", token());
        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.clone()))
            .unwrap();
        let response = send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(text(response).await, body);
    }

    #[tokio::test]
    async fn mismatched_token_is_refused() {
        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(CSRF_HEADER, "cd".repeat(32))
            .body(Body::from("x"))
            .unwrap();
        assert_eq!(send(request).await.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn cross_site_origin_is_refused_even_with_a_valid_token() {
        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(CSRF_HEADER, token())
            .header(header::HOST, "localhost:8080")
            .header(header::ORIGIN, "http://evil.example")
            .body(Body::from("x"))
            .unwrap();
        assert_eq!(send(request).await.status(), StatusCode::FORBIDDEN);

        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(CSRF_HEADER, token())
            .header("sec-fetch-site", "cross-site")
            .body(Body::from("x"))
            .unwrap();
        assert_eq!(send(request).await.status(), StatusCode::FORBIDDEN);

        let request = Request::post("/echo")
            .header(header::COOKIE, cookie_header())
            .header(CSRF_HEADER, token())
            .header(header::HOST, "localhost:8080")
            .header(header::ORIGIN, "http://localhost:8080")
            .body(Body::from("x"))
            .unwrap();
        assert_eq!(send(request).await.status(), StatusCode::OK);
    }
}
