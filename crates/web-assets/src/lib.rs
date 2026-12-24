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
        "print.css" => Some(Asset {
            content_type: "text/css; charset=utf-8",
            body: include_bytes!("../assets/print.css"),
        }),
        "session-live.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/session-live.js"),
        }),
        "htmx.min.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/htmx.min.js"),
        }),
        "nacl-fast.min.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/nacl-fast.min.js"),
        }),
        "blake2b.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/blake2b.js"),
        }),
        "seal.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/seal.js"),
        }),
        "ballot.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/ballot.js"),
        }),
        "stage-preview.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/stage-preview.js"),
        }),
        "toast.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/toast.js"),
        }),
        "setup-scope.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/setup-scope.js"),
        }),
        "voters-upload.js" => Some(Asset {
            content_type: "text/javascript; charset=utf-8",
            body: include_bytes!("../assets/voters-upload.js"),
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
    fn the_print_stylesheet_is_embedded_css_and_needs_no_network() {
        let css = asset("print.css").unwrap();
        assert_eq!(css.content_type, "text/css; charset=utf-8");
        let text = std::str::from_utf8(css.body).unwrap();
        assert!(text.contains("page-break-after"));
        assert!(text.contains("r5-box"));
        assert!(!text.contains("http://") && !text.contains("https://"));
    }

    #[test]
    fn the_sealing_scripts_are_embedded_and_need_no_network_or_eval() {
        for name in ["nacl-fast.min.js", "blake2b.js", "seal.js"] {
            let js = asset(name).unwrap();
            assert!(js.content_type.starts_with("text/javascript"), "{name}");
            let text = std::str::from_utf8(js.body).unwrap();
            assert!(!text.is_empty(), "{name}");
            // Upstream comments may carry a project URL, so URLs are only
            // checked in our own script below.
            for forbidden in ["XMLHttpRequest", "fetch(", "importScripts", "WebSocket"] {
                assert!(!text.contains(forbidden), "{name} contains {forbidden}");
            }
        }
        let seal = std::str::from_utf8(asset("seal.js").unwrap().body).unwrap();
        assert!(!seal.contains("http://") && !seal.contains("https://"));
        for needed in ["getRandomValues", "blake2bInit", "EvoteSeal", "sealBallot"] {
            assert!(seal.contains(needed), "{needed}");
        }
        // The page must not need the WebCrypto subtle API (plain HTTP).
        assert!(!seal.contains("crypto.subtle") && !seal.contains(".subtle"));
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
        for needed in ["EventSource", "/session/state", "performance.now"] {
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
    fn ballot_script_is_embedded_and_handles_submit_responses_without_markup_injection() {
        let js = asset("ballot.js").unwrap();
        assert!(js.content_type.starts_with("text/javascript"));
        let text = std::str::from_utf8(js.body).unwrap();
        for needed in [
            "/vote/submit",
            "sessionStorage",
            "sealBallot",
            "403",
            "409",
            "410",
            "503",
            "Retry-After",
        ] {
            assert!(text.contains(needed), "{needed}");
        }
        for forbidden in [
            "eval(",
            "innerHTML",
            "document.write",
            "http://",
            "https://",
        ] {
            assert!(!text.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn receipt_script_is_embedded_and_local() {
        let ballot = std::str::from_utf8(asset("ballot.js").unwrap().body).unwrap();
        for needed in ["receipt-code", "sessionStorage", "unlock"] {
            assert!(ballot.contains(needed), "{needed}");
        }
        for forbidden in ["innerHTML", "document.write", "http://", "https://"] {
            assert!(!ballot.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn the_stylesheet_has_both_density_modes_and_dark_tokens_and_no_external_loads() {
        let css = std::str::from_utf8(asset("app.css").unwrap().body).unwrap();
        for needed in [
            ".ui-operator",
            "html:has(body.ui-operator)",
            "prefers-color-scheme: dark",
            "appearance: none",
            "--primary: #0f2c59",
        ] {
            assert!(css.contains(needed), "{needed}");
        }
        // Voter-only hacks no longer apply to every page.
        assert!(!css.contains("border-top: 0.5rem"));
        assert_eq!(
            css.matches("main > p > a").count(),
            css.matches(".ui-voter main > p > a").count(),
            "the plain-link tap area must stay scoped to voter pages"
        );
        // The licence banner names tailwindcss.com and the chevron's SVG needs
        // its XML namespace; neither is fetched. Anything else would be.
        let banner_end = css.find("*/").unwrap() + 2;
        let body = css[banner_end..].replace("http://www.w3.org/2000/svg", "");
        for forbidden in ["http://", "https://", "@import", "@font-face"] {
            assert!(!body.contains(forbidden), "{forbidden}");
        }
        for url in body.match_indices("url(") {
            assert!(body[url.0..].starts_with("url(\"data:image/svg+xml,"));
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
        for placeholder in ["{{title}}", "{{csrf}}", "{{ui}}", "{{content}}"] {
            assert!(base.contains(placeholder));
        }
        assert!(!base.contains("http://") && !base.contains("https://"));
        assert!(template("../Cargo.toml").is_none());
    }
}
