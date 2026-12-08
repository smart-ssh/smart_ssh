//! Spec 0012, §3: the webview never leaves the app. Every navigation of a
//! webview to anything but the app's own origin is refused, so a link in an
//! AI answer or document cannot replace the app's interface with a foreign
//! page. Links to the web open in the system browser from the frontend
//! instead (`frontend/src/components/chat/MarkdownLink.tsx`).

use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Manager, Runtime, Url};

/// The plugin that installs the guard for every webview of the app.
pub(crate) fn plugin<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("navigation-guard")
        .on_navigation(|webview, url| {
            let dev_url = webview.config().build.dev_url.clone();
            let allowed = is_app_url(url, dev_url.as_ref());
            if !allowed {
                // The URL itself can carry chat content; only the scheme is
                // logged.
                tracing::warn!(
                    scheme = url.scheme(),
                    "navigation away from the app refused"
                );
            }
            allowed
        })
        .build()
}

/// Whether `url` belongs to the app: its bundled assets (`tauri://localhost`
/// on macOS and Linux, `http(s)://tauri.localhost` on Windows and Android)
/// or, in a debug build, the frontend dev server (`dev_url`).
pub(crate) fn is_app_url(url: &Url, dev_url: Option<&Url>) -> bool {
    let host = url.host_str();
    let bundled = match url.scheme() {
        "tauri" => host == Some("localhost"),
        "http" | "https" => host == Some("tauri.localhost") && url.port().is_none(),
        _ => false,
    };
    bundled || (cfg!(debug_assertions) && dev_url.is_some_and(|dev| same_origin(url, dev)))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn test_the_app_origin_is_allowed() {
        for allowed in [
            "tauri://localhost",
            "tauri://localhost/index.html#/settings",
            "http://tauri.localhost/",
            "https://tauri.localhost/assets/x.js",
        ] {
            assert!(is_app_url(&url(allowed), None), "{allowed}");
        }
    }

    #[test]
    fn test_every_other_target_is_refused() {
        for refused in [
            "https://example.com/",
            "http://example.com/?q=secret",
            "https://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "tauri://evil",
            "file:///etc/passwd",
            "data:text/html,<p>x</p>",
            "javascript:alert(1)",
            "about:blank",
            "mailto:a@example.com",
        ] {
            assert!(!is_app_url(&url(refused), None), "{refused}");
        }
    }

    #[test]
    fn test_the_dev_server_counts_only_in_debug_builds_and_only_its_origin() {
        let dev = url("http://localhost:5173");
        assert_eq!(
            is_app_url(&url("http://localhost:5173/src/main.tsx"), Some(&dev)),
            cfg!(debug_assertions)
        );
        assert!(!is_app_url(&url("http://localhost:5174/"), Some(&dev)));
        assert!(!is_app_url(&url("https://localhost:5173/"), Some(&dev)));
    }
}
