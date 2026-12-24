//! The built React app embedded in the binary.
//!
//! See `docs/react-migration-plan.md`. Nothing readable sits beside the binary
//! on disk, and nothing is fetched from a CDN.

/// An embedded static file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub content_type: &'static str,
    pub body: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/app_files.rs"));

fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// A file of the React build, by its path below `frontend/dist`. `None` when
/// there is no such file, or the binary was built without the app.
#[must_use]
pub fn app_file(path: &str) -> Option<Asset> {
    APP_FILES
        .iter()
        .find(|(name, _)| *name == path)
        .map(|&(name, body)| Asset {
            content_type: content_type(name),
            body,
        })
}
