//! Cookie settings and the same-origin check the JSON API uses.
//!
//! Cookies are HttpOnly and SameSite=Strict, with `Secure` added when HTTPS
//! is switched on (M8.6). The API has no CSRF token: unsafe requests are
//! refused when the browser says they came from another site.

use axum::http::{HeaderMap, HeaderValue, Method, header};

/// Set to true when HTTPS is on (M8.6).
const COOKIES_SECURE: bool = false;
/// Random bytes in an opaque cookie token (session, device secret, ticket).
const TOKEN_BYTES: usize = 32;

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
