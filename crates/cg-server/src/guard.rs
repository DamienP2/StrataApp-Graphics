//! Requests a page of another site makes with the user's cookie (CSRF), and
//! what only the server's own machine may do.
//!
//! The web app (Designer, Operator…) is served by this server, so its calls
//! come from the same origin wherever the browser runs: another PC on the
//! network passes like the server itself. Automation (API keys, Companion,
//! the tray app, curl) sends no `Origin` and is not concerned.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::state::Shared;

/// `host[:port]` of an origin or a Host header, lower case, without the
/// scheme's default port.
fn authority(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    let (scheme, rest) = match s.split_once("://") {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (String::new(), s),
    };
    let rest = rest.split('/').next().unwrap_or("").to_string();
    match (scheme.as_str(), rest.rsplit_once(':')) {
        ("http", Some((h, "80"))) | ("https", Some((h, "443"))) => h.to_string(),
        _ => rest,
    }
}

/// Whether the request comes from a page of another site (its `Origin` is
/// neither this server's address, nor the address a reverse proxy forwarded,
/// nor one of `trusted`).
pub fn cross_site(headers: &HeaderMap, trusted: &[String]) -> bool {
    // Browsers on HTTPS or localhost tell it directly (« same-site »: another
    // port or name of the same site, an application of its own: checked below).
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if site.eq_ignore_ascii_case("cross-site") {
            return !origin_trusted(headers, trusted);
        }
        if !site.eq_ignore_ascii_case("same-site") {
            return false;
        }
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if origin.trim() == "null" {
        // A sandboxed page or a local file.
        return true;
    }
    let o = authority(origin);
    let scheme = origin
        .split("://")
        .next()
        .unwrap_or("http")
        .to_ascii_lowercase();
    let mine = |v: &str| {
        v.split(',')
            .any(|h| authority(&format!("{scheme}://{}", h.trim())) == o)
    };
    let ok = ["host", "x-forwarded-host"].iter().any(|k| {
        headers
            .get(*k)
            .and_then(|v| v.to_str().ok())
            .is_some_and(mine)
    });
    !ok && !origin_trusted(headers, trusted)
}

fn origin_trusted(headers: &HeaderMap, trusted: &[String]) -> bool {
    let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let o = authority(o);
    trusted.iter().any(|t| authority(t) == o)
}

fn changes(req: &Request) -> bool {
    !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        || req
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

/// `?key=pcg_…`: the API key is what signs the request in (never the cookie).
fn with_api_key(query: Option<&str>) -> bool {
    query.is_some_and(|q| {
        q.split('&').any(|kv| {
            kv.strip_prefix("key=")
                .is_some_and(|k| k.starts_with(crate::auth::API_KEY_PREFIX))
        })
    })
}

fn with_cookie_only(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION).is_none() && h.contains_key(header::COOKIE)
}

/// Refuses what changes something (and live connections) when a page of
/// another site sends it with the user's cookie. API keys pass.
pub async fn csrf(State(s): State<Shared>, req: Request, next: Next) -> Response {
    if changes(&req)
        && with_cookie_only(req.headers())
        && !with_api_key(req.uri().query())
        && cross_site(req.headers(), &s.config.load().trusted_origins)
    {
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("?");
        tracing::warn!(
            "refused {} {} sent by another site ({origin}); add it to trustedOrigins in the settings file if it is yours",
            req.method(),
            req.uri().path()
        );
        return (
            StatusCode::FORBIDDEN,
            "request sent by another site refused",
        )
            .into_response();
    }
    next.run(req).await
}

/// What an HTML5 output page reads, reached through the Core's relay with
/// no identity (`[relay] public`, under `/output/`): `/output/_/<path>`
/// is `/<path>`, for these reads only, and always anonymous.
pub fn public_read(req: &mut axum::http::Request<axum::body::Body>) {
    let Some(rest) = req.uri().path().strip_prefix("/output/_/") else {
        return;
    };
    let path = format!("/{rest}");
    let seg: Vec<&str> = path.split('/').collect();
    let allowed = req.method() == axum::http::Method::GET
        && !rest.contains("..")
        && (matches!(
            path.as_str(),
            "/ws" | "/api/inputs" | "/api/fonts" | "/api/qr" | "/api/web/proxy"
        ) || path.starts_with("/api/fonts/file/")
            || matches!(
                seg.as_slice(),
                ["", "api", "inputs", _, "snapshot.jpg" | "live.mjpeg"]
            )
            || matches!(seg.as_slice(), ["", "api", "channels", _, "slate.png"]));
    if !allowed {
        return;
    }
    let pq = match req.uri().query() {
        Some(q) => format!("{path}?{q}"),
        None => path,
    };
    let Ok(uri) = pq.parse::<axum::http::Uri>() else {
        return;
    };
    *req.uri_mut() = uri;
    let h = req.headers_mut();
    let names: Vec<_> = h
        .keys()
        .filter(|k| k.as_str().starts_with("x-strata-"))
        .cloned()
        .collect();
    for k in names {
        h.remove(k);
    }
    h.remove(header::AUTHORIZATION);
    h.remove(header::COOKIE);
}

/// What the HTML5 MOS plugin reads, reached through the Core's relay with no
/// identity (`[relay] public`, under `/mos/`): `/mos/_/<path>` is `/<path>`,
/// for these reads only, with the plugin's API key (`Authorization: Bearer
/// pcg_…` or `?key=pcg_…`) and never the cookies or the Core's headers.
/// False: not one of them (left as it is).
pub fn plugin_read(req: &mut axum::http::Request<axum::body::Body>) -> bool {
    let Some(rest) = req.uri().path().strip_prefix("/mos/_/") else {
        return false;
    };
    let path = format!("/{rest}");
    let seg: Vec<&str> = path.split('/').collect();
    let allowed = req.method() == axum::http::Method::GET
        && !rest.contains("..")
        && (matches!(
            path.as_str(),
            "/api/mos/info" | "/api/projects" | "/api/fonts" | "/api/inputs" | "/api/qr"
        ) || matches!(seg.as_slice(), ["", "api", "projects", _])
            || matches!(
                seg.as_slice(),
                ["", "api", "projects", _, "templates", _, "thumbnail.png"]
            )
            || matches!(seg.as_slice(), ["", "api", "inputs", _, "snapshot.jpg"]));
    if !allowed {
        return false;
    }
    let pq = match req.uri().query() {
        Some(q) => format!("{path}?{q}"),
        None => path,
    };
    let Ok(uri) = pq.parse::<axum::http::Uri>() else {
        return false;
    };
    *req.uri_mut() = uri;
    let h = req.headers_mut();
    let names: Vec<_> = h
        .keys()
        .filter(|k| k.as_str().starts_with("x-strata-"))
        .cloned()
        .collect();
    for k in names {
        h.remove(k);
    }
    h.remove(header::COOKIE);
    true
}

/// The API key of a request (`Authorization: Bearer pcg_…` or `?key=pcg_…`).
fn api_key_of(req: &Request) -> Option<String> {
    let query = req.uri().query().and_then(|q| {
        q.split('&')
            .find_map(|kv| kv.strip_prefix("key="))
            .filter(|k| k.starts_with(crate::auth::API_KEY_PREFIX))
            .map(str::to_string)
    });
    query.or_else(|| {
        req.headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| t.trim().to_string())
            .filter(|t| t.starts_with(crate::auth::API_KEY_PREFIX))
    })
}

/// `/mos/_/…` (see [`plugin_read`]): 401 without a valid API key, 404
/// for what the plugin does not read.
pub async fn mos_plugin(State(s): State<Shared>, mut req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/mos/_/") {
        return next.run(req).await;
    }
    if !api_key_of(&req).is_some_and(|k| s.auth.user_for_token(&k).is_some()) {
        return (StatusCode::UNAUTHORIZED, "API key required").into_response();
    }
    if !plugin_read(&mut req) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    next.run(req).await
}

/// Files people upload, served so that none can run as a page of this site
/// (an HTML or SVG file opened directly gets no access to the session).
pub async fn uploaded_files(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox allow-scripts allow-popups allow-forms"),
    );
    res
}

/// On every answer: no guessing a file's type from its content.
pub async fn every_answer(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    h.entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("same-origin"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, v.parse().unwrap());
        }
        m
    }

    #[test]
    fn output_pages_read_a_few_routes_anonymously() {
        let req = |m: &str, p: &str| {
            let mut r = axum::http::Request::builder()
                .method(m)
                .uri(p)
                .header("x-strata-user-id", "u1")
                .body(axum::body::Body::empty())
                .unwrap();
            public_read(&mut r);
            r
        };
        let r = req("GET", "/output/_/ws?channel=news");
        assert_eq!(r.uri().to_string(), "/ws?channel=news");
        assert!(r.headers().get("x-strata-user-id").is_none());
        assert_eq!(
            req("GET", "/output/_/api/inputs/cam/live.mjpeg")
                .uri()
                .path(),
            "/api/inputs/cam/live.mjpeg"
        );
        assert_eq!(
            req("GET", "/output/_/api/channels/a/slate.png")
                .uri()
                .path(),
            "/api/channels/a/slate.png"
        );
        // Anything else stays where it is (the page, then a 404).
        assert_eq!(
            req("POST", "/output/_/api/qr").uri().path(),
            "/output/_/api/qr"
        );
        assert_eq!(
            req("GET", "/output/_/api/projects").uri().path(),
            "/output/_/api/projects"
        );
        assert_eq!(
            req("GET", "/output/_/api/inputs/cam/cut").uri().path(),
            "/output/_/api/inputs/cam/cut"
        );
    }

    #[test]
    fn the_mos_plugin_reads_a_few_routes_with_its_key() {
        let req = |m: &str, p: &str| {
            let mut r = axum::http::Request::builder()
                .method(m)
                .uri(p)
                .header("x-strata-user-id", "u1")
                .header("cookie", "a=b")
                .header("authorization", "Bearer pcg_abc")
                .body(axum::body::Body::empty())
                .unwrap();
            let mapped = plugin_read(&mut r);
            (mapped, r)
        };
        let (ok, r) = req("GET", "/mos/_/api/mos/info");
        assert!(ok);
        assert_eq!(r.uri().to_string(), "/api/mos/info");
        assert!(r.headers().get("x-strata-user-id").is_none());
        assert!(r.headers().get("cookie").is_none());
        assert_eq!(r.headers()["authorization"], "Bearer pcg_abc");
        assert_eq!(
            req("GET", "/mos/_/api/projects").1.uri().path(),
            "/api/projects"
        );
        assert_eq!(
            req("GET", "/mos/_/api/projects/demo").1.uri().path(),
            "/api/projects/demo"
        );
        let (_, r) = req(
            "GET",
            "/mos/_/api/projects/demo/templates/lt/thumbnail.png?w=480&key=pcg_abc",
        );
        assert_eq!(
            r.uri().to_string(),
            "/api/projects/demo/templates/lt/thumbnail.png?w=480&key=pcg_abc"
        );
        // Anything else stays where it is (then refused).
        for (m, p) in [
            ("PUT", "/mos/_/api/projects/demo"),
            ("GET", "/mos/_/api/keys"),
            ("GET", "/mos/_/api/channels/main/state"),
            ("GET", "/mos/_/api/projects/../keys"),
            ("GET", "/mos/plugin"),
        ] {
            let (ok, r) = req(m, p);
            assert!(!ok, "{m} {p}");
            assert_eq!(r.uri().path(), p);
            assert!(r.headers().get("x-strata-user-id").is_some());
        }
        // The key: as Bearer or in the address, an API key only.
        let with = |uri: &str, auth: Option<&str>| {
            let mut b = axum::http::Request::builder().uri(uri);
            if let Some(a) = auth {
                b = b.header("authorization", a);
            }
            api_key_of(&b.body(axum::body::Body::empty()).unwrap())
        };
        assert_eq!(
            with("/mos/_/api/projects", Some("Bearer pcg_1")).as_deref(),
            Some("pcg_1")
        );
        assert_eq!(
            with("/mos/_/api/projects?key=pcg_2", None).as_deref(),
            Some("pcg_2")
        );
        assert_eq!(
            with("/mos/_/api/projects", Some("Bearer core-session")),
            None
        );
        assert_eq!(with("/mos/_/api/projects", None), None);
    }

    #[test]
    fn another_pc_of_the_network_is_the_same_site() {
        let x = h(&[
            ("host", "192.168.1.10:8080"),
            ("origin", "http://192.168.1.10:8080"),
        ]);
        assert!(!cross_site(&x, &[]));
        // No Origin at all: automation.
        assert!(!cross_site(&h(&[("host", "10.0.0.2:8080")]), &[]));
        // Behind a reverse proxy that keeps the name.
        let x = h(&[
            ("host", "cg.example.org"),
            ("origin", "https://cg.example.org"),
        ]);
        assert!(!cross_site(&x, &[]));
        let x = h(&[
            ("host", "127.0.0.1:8080"),
            ("x-forwarded-host", "cg.example.org"),
            ("origin", "https://cg.example.org"),
        ]);
        assert!(!cross_site(&x, &[]));
        let x = h(&[
            ("host", "localhost:8080"),
            ("sec-fetch-site", "same-origin"),
        ]);
        assert!(!cross_site(&x, &[]));
    }

    #[test]
    fn a_page_of_another_site_is_not() {
        let x = h(&[
            ("host", "192.168.1.10:8080"),
            ("origin", "http://evil.example"),
        ]);
        assert!(cross_site(&x, &[]));
        let x = h(&[
            ("host", "192.168.1.10:8080"),
            ("origin", "http://192.168.1.10:9999"),
        ]);
        assert!(cross_site(&x, &[]));
        let x = h(&[
            ("host", "localhost:8080"),
            ("sec-fetch-site", "cross-site"),
            ("origin", "https://evil.example"),
        ]);
        assert!(cross_site(&x, &[]));
        assert!(cross_site(&h(&[("host", "a:1"), ("origin", "null")]), &[]));
        // Another port of the same machine, or a site of the same domain.
        let y = h(&[
            ("host", "cg.example.org"),
            ("sec-fetch-site", "same-site"),
            ("origin", "https://other.example.org"),
        ]);
        assert!(cross_site(&y, &[]));
        let y = h(&[("host", "10.0.0.2"), ("origin", "http://10.0.0.2:9999")]);
        assert!(cross_site(&y, &[]));
        // A key only passes as an API key.
        assert!(!with_api_key(Some("key=x")));
        assert!(!with_api_key(Some("monkey=pcg_1")));
        assert!(with_api_key(Some("a=1&key=pcg_abc")));
        // Unless trusted.
        assert!(!cross_site(&x, &["https://evil.example".into()]));
    }
}
