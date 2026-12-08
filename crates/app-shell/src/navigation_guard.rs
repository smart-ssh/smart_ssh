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
            let config = webview.config();
            let origin = AppOrigin {
                https_scheme: config.app.windows.iter().any(|w| w.use_https_scheme),
                dev_url: config.build.dev_url.as_ref().filter(|_| tauri::is_dev()),
            };
            let allowed = is_app_url(url, &origin);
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

/// What counts as the app's own origin.
pub(crate) struct AppOrigin<'a> {
    /// `useHttpsScheme` of the window config (Windows and Android only).
    pub(crate) https_scheme: bool,
    /// The frontend dev server; `None` outside `tauri dev`.
    pub(crate) dev_url: Option<&'a Url>,
}

/// Whether `url` belongs to the app: its bundled assets under the scheme
/// Tauri uses on this platform, or the frontend dev server while developing.
pub(crate) fn is_app_url(url: &Url, origin: &AppOrigin<'_>) -> bool {
    bundled_asset(url, origin.https_scheme)
        || origin.dev_url.is_some_and(|dev| same_origin(url, dev))
}

/// `tauri://localhost` on macOS, iOS and Linux.
#[cfg(not(any(windows, target_os = "android")))]
fn bundled_asset(url: &Url, _https_scheme: bool) -> bool {
    url.scheme() == "tauri" && url.host_str() == Some("localhost") && url.port().is_none()
}

/// `http://tauri.localhost` on Windows and Android; `https` only with
/// `useHttpsScheme`.
#[cfg(any(windows, target_os = "android"))]
fn bundled_asset(url: &Url, https_scheme: bool) -> bool {
    let scheme = if https_scheme { "https" } else { "http" };
    url.scheme() == scheme && url.host_str() == Some("tauri.localhost") && url.port().is_none()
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

    const PLAIN: AppOrigin<'static> = AppOrigin {
        https_scheme: false,
        dev_url: None,
    };

    #[cfg(not(any(windows, target_os = "android")))]
    #[test]
    fn test_the_app_origin_of_this_platform_is_allowed() {
        for allowed in [
            "tauri://localhost",
            "tauri://localhost/index.html#/settings",
        ] {
            assert!(is_app_url(&url(allowed), &PLAIN), "{allowed}");
        }
        for other_platform in ["http://tauri.localhost/", "https://tauri.localhost/"] {
            assert!(
                !is_app_url(&url(other_platform), &PLAIN),
                "{other_platform}"
            );
        }
    }

    #[cfg(any(windows, target_os = "android"))]
    #[test]
    fn test_the_app_origin_of_this_platform_is_allowed() {
        assert!(is_app_url(
            &url("http://tauri.localhost/assets/x.js"),
            &PLAIN
        ));
        assert!(!is_app_url(&url("https://tauri.localhost/"), &PLAIN));
        assert!(!is_app_url(&url("tauri://localhost"), &PLAIN));
        let https = AppOrigin {
            https_scheme: true,
            dev_url: None,
        };
        assert!(is_app_url(&url("https://tauri.localhost/"), &https));
        assert!(!is_app_url(&url("http://tauri.localhost/"), &https));
    }

    #[test]
    fn test_every_other_target_is_refused() {
        for refused in [
            "https://example.com/",
            "http://example.com/?q=secret",
            "https://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "tauri://evil",
            "tauri://localhost:8080/",
            "file:///etc/passwd",
            "data:text/html,<p>x</p>",
            "javascript:alert(1)",
            "about:blank",
            "mailto:a@example.com",
        ] {
            assert!(!is_app_url(&url(refused), &PLAIN), "{refused}");
        }
    }

    #[test]
    fn test_the_dev_server_counts_only_with_its_exact_origin() {
        let dev = url("http://localhost:5173");
        let developing = AppOrigin {
            https_scheme: false,
            dev_url: Some(&dev),
        };
        assert!(is_app_url(
            &url("http://localhost:5173/src/main.tsx"),
            &developing
        ));
        assert!(!is_app_url(&url("http://localhost:5174/"), &developing));
        assert!(!is_app_url(&url("https://localhost:5173/"), &developing));
        assert!(!is_app_url(&url("http://localhost:5173/"), &PLAIN));
    }
}
