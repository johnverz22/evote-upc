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
        "display.css" => Some(Asset {
            content_type: "text/css; charset=utf-8",
            body: include_bytes!("../assets/display.css"),
        }),
        "session-live.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/session-live.js"),
        }),
        "htmx.min.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/htmx.min.js"),
        }),
        _ => None,
    }
}

/// Looks up an embedded page template by name.
///
/// Templates are compiled into the binary like the assets, so nothing
/// readable sits beside it on disk.
#[must_use]
pub fn template(name: &str) -> Option<&'static str> {
    match name {
        "base.html" => Some(include_str!("../templates/base.html")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{asset, template};

    #[test]
    fn known_asset_is_embedded() {
        let css = asset("app.css").unwrap();
        assert!(css.content_type.starts_with("text/css"));
        assert!(!css.body.is_empty());
    }

    #[test]
    fn htmx_is_vendored_and_embedded() {
        let js = asset("htmx.min.js").unwrap();
        assert!(js.content_type.starts_with("text/javascript"));
        assert!(!js.body.is_empty());
    }

    #[test]
    fn the_live_script_is_embedded_and_uses_no_inline_or_eval_tricks() {
        let js = asset("session-live.js").unwrap();
        assert!(js.content_type.starts_with("text/javascript"));
        let text = std::str::from_utf8(js.body).unwrap();
        for needed in [
            "EventSource",
            "/session/state",
            "getRandomValues",
            "performance.now",
        ] {
            assert!(text.contains(needed), "{needed}");
        }
        for forbidden in [
            "eval(",
            "new Function",
            "innerHTML",
            "document.write",
            "http://",
            "https://",
        ] {
            assert!(!text.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn unknown_and_traversal_paths_are_absent() {
        assert!(asset("missing.js").is_none());
        assert!(asset("../Cargo.toml").is_none());
    }

    #[test]
    fn base_template_is_embedded_and_loads_only_local_files() {
        let base = template("base.html").unwrap();
        assert!(base.contains("/assets/app.css"));
        assert!(base.contains("/assets/htmx.min.js"));
        for placeholder in ["{{title}}", "{{csrf}}", "{{content}}"] {
            assert!(base.contains(placeholder));
        }
        assert!(!base.contains("http://") && !base.contains("https://"));
        assert!(template("../Cargo.toml").is_none());
    }
}
