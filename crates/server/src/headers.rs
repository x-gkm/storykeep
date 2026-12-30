//! Headers that tell the browser what the page may do, on every answer.

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use warp::{
    http::{HeaderMap, HeaderValue, header},
    reply::Response,
};

/// Where maps and place names come from (the client's `map.rs`).
const MAPS: &str = "https://tile.openstreetmap.org https://nominatim.openstreetmap.org";

/// The Content-Security-Policy for the page `index_html`: its own scripts (the ones written
/// into it by their hash) and nobody else's.
pub fn policy(index_html: &str) -> String {
    let mut scripts = String::from("'self' 'wasm-unsafe-eval'");
    let mut rest = index_html;
    while let Some(start) = rest.find("<script") {
        let Some(open) = rest[start..].find('>') else {
            break;
        };
        let body = &rest[start + open + 1..];
        let Some(end) = body.find("</script>") else {
            break;
        };
        if !body[..end].trim().is_empty() {
            let hash = STANDARD.encode(Sha256::digest(&body.as_bytes()[..end]));
            scripts.push_str(&format!(" 'sha256-{hash}'"));
        }
        rest = &body[end..];
    }
    format!(
        "default-src 'self'; script-src {scripts}; style-src 'self' 'unsafe-inline'; \
         img-src 'self' blob: data:; connect-src 'self' {MAPS}; object-src 'none'; \
         base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    )
}

/// Whether the browser got here over HTTPS (through a proxy) at a real address: `localhost`
/// must not be remembered as HTTPS only.
fn is_public_https(request: &HeaderMap) -> bool {
    let is = |name: &str, f: fn(&str) -> bool| {
        request
            .get(name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(f)
    };
    is("x-forwarded-proto", |p| p == "https")
        && is("host", |h| {
            !h.starts_with("localhost") && !h.starts_with("127.") && !h.starts_with('[')
        })
}

pub fn add(policy: Option<&HeaderValue>, request: &HeaderMap, r: &mut Response) {
    let h = r.headers_mut();
    let set = |h: &mut HeaderMap, name, value| {
        h.insert(name, HeaderValue::from_static(value));
    };
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(h, header::X_FRAME_OPTIONS, "DENY");
    set(
        h,
        header::REFERRER_POLICY,
        "strict-origin-when-cross-origin",
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static("geolocation=(self), camera=(), microphone=()"),
    );
    if is_public_https(request) {
        set(h, header::STRICT_TRANSPORT_SECURITY, "max-age=31536000");
    }
    if let Some(policy) = policy {
        h.insert(header::CONTENT_SECURITY_POLICY, policy.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pages_own_scripts_run() {
        let p = policy("<script src=\"a.js\"></script><script type=\"module\">go()</script>");
        let hash = STANDARD.encode(Sha256::digest(b"go()"));
        assert!(p.contains(&format!("'sha256-{hash}'")));
        assert_eq!(p.matches("sha256-").count(), 1);
    }

    #[test]
    fn https_is_only_insisted_on_at_a_real_address() {
        let sent = |host: &'static str, proto: &'static str| {
            let mut request = HeaderMap::new();
            request.insert("host", HeaderValue::from_static(host));
            request.insert("x-forwarded-proto", HeaderValue::from_static(proto));
            let mut r = Response::default();
            add(None, &request, &mut r);
            assert_eq!(r.headers()["x-frame-options"], "DENY");
            r.headers().contains_key("strict-transport-security")
        };
        assert!(sent("storykeep.example", "https"));
        assert!(!sent("storykeep.example", "http"));
        assert!(!sent("localhost", "https"));
        assert!(!sent("127.0.0.1:3030", "https"));
    }
}
