//! CSS, JavaScript, the sealing library and templates embedded in the binary.
//!
//! See `docs/software-plan.md` section 11. Nothing readable sits beside the
//! binary on disk, and nothing is fetched from a CDN.

/// An embedded static file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub content_type: &'static str,
    pub body: &'static [u8],
}

/// Looks up an embedded asset by its path below `/assets/`.
#[must_use]
pub fn asset(path: &str) -> Option<Asset> {
    match path {
        "app.css" => Some(Asset {
            content_type: "text/css; charset=utf-8",
            body: include_bytes!("../assets/app.css"),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::asset;

    #[test]
    fn known_asset_is_embedded() {
        let css = asset("app.css").unwrap();
        assert!(css.content_type.starts_with("text/css"));
        assert!(!css.body.is_empty());
    }

    #[test]
    fn unknown_and_traversal_paths_are_absent() {
        assert!(asset("missing.js").is_none());
        assert!(asset("../Cargo.toml").is_none());
    }
}
