//! Serves the built client (`dist/`) with SPA fallback to `index.html`, either from a
//! directory or, with the `bundle` feature, from the copy embedded in the binary.
//! Never matches `/api/...` (handled before this filter).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

use bytes::Bytes;
use warp::{
    Filter, Rejection, Reply,
    filters::{
        BoxedFilter,
        path::{FullPath, Tail},
    },
    http::{HeaderValue, StatusCode, header},
    reply::Response,
};

/// Where the client's files come from.
#[derive(Debug, Clone)]
pub enum Client {
    Dir(PathBuf),
    /// Embedded at compile time (`bundle` feature).
    #[cfg(feature = "bundle")]
    Embedded,
}

/// The page itself, to read its scripts from.
pub fn index_html(client: &Client) -> Option<String> {
    match client {
        Client::Dir(dir) => std::fs::read_to_string(dir.join("index.html")).ok(),
        #[cfg(feature = "bundle")]
        Client::Embedded => embedded::index_html(),
    }
}

/// Must be asked for again each time (answered with 304 if it is the same), so new deploys
/// are picked up.
fn no_cache(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// The program's files carry a hash of what is in them in their names: once fetched they
/// never have to be asked for again.
fn forever(path: &str, mut r: Response) -> Response {
    if path.starts_with("storykeep-client-") && r.status().is_success() {
        r.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    r
}

/// Compressed copies the build leaves next to the large files (`Trunk.toml`), smallest
/// first: what they end in, and what browsers call them.
const COMPRESSED: [(&str, &str); 2] = [("br", "br"), ("gz", "gzip")];

/// Those of [`COMPRESSED`] a browser takes, from its `Accept-Encoding`.
fn accepted(accepts: Option<&str>) -> impl Iterator<Item = (&'static str, &'static str)> {
    let accepts = accepts.unwrap_or_default().to_ascii_lowercase();
    COMPRESSED.into_iter().filter(move |(_, name)| {
        accepts.split(',').any(|a| {
            let mut parts = a.split(';').map(str::trim);
            let refused = |q: &str| q.strip_prefix("q=").is_some_and(|q| q.parse() == Ok(0.0));
            parts.next() == Some(name) && !parts.any(refused)
        })
    })
}

fn mark_compressed(r: &mut Response, encoding: &'static str) {
    let h = r.headers_mut();
    h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
}

/// The compressed copy of a file in `dir`, if there is one the browser takes. Rejected
/// otherwise: the plain file is served then.
async fn compressed(
    dir: Arc<Path>,
    path: String,
    etag: Option<String>,
    accepts: Option<String>,
) -> Result<Response, Rejection> {
    let kind = match path.rsplit_once('.').map(|(_, end)| end) {
        Some("wasm") => "application/wasm",
        Some("js") => "text/javascript",
        Some("glb") => "model/gltf-binary",
        Some("ttf") => "font/ttf",
        Some("svg") => "image/svg+xml",
        _ => return Err(warp::reject::not_found()),
    };
    // Only names the build makes: nothing that leads out of the directory.
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !path.split('/').all(plain) {
        return Err(warp::reject::not_found());
    }
    for (end, encoding) in accepted(accepts.as_deref()) {
        let file = dir.join(format!("{path}.{end}"));
        let Ok(meta) = tokio::fs::metadata(&file).await else {
            continue;
        };
        let changed = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let tag = format!("\"{:x}-{changed:x}-{end}\"", meta.len());
        let mut r = Response::default();
        if etag.is_some_and(|e| e.split(',').any(|e| e.trim() == tag)) {
            *r.status_mut() = StatusCode::NOT_MODIFIED;
        } else {
            let Ok(data) = tokio::fs::read(&file).await else {
                return Err(warp::reject::not_found());
            };
            let len = data.len();
            r = Response::new(Bytes::from(data).into());
            r.headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        }
        mark_compressed(&mut r, encoding);
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
        if let Ok(tag) = HeaderValue::from_str(&tag) {
            h.insert(header::ETAG, tag);
        }
        return Ok(forever(&path, no_cache(r)));
    }
    Err(warp::reject::not_found())
}

pub fn routes(client: Client) -> BoxedFilter<(Response,)> {
    match client {
        Client::Dir(dir) => {
            let index = dir.join("index.html");
            let from: Arc<Path> = dir.as_path().into();
            let small = warp::path::tail()
                .and(warp::header::optional::<String>("if-none-match"))
                .and(warp::header::optional::<String>("accept-encoding"))
                .and_then(move |tail: Tail, etag, accepts| {
                    compressed(from.clone(), tail.as_str().to_owned(), etag, accepts)
                });
            let files = warp::path::full().and(warp::fs::dir(dir)).map(
                |path: FullPath, f: warp::fs::File| {
                    forever(
                        path.as_str().trim_start_matches('/'),
                        no_cache(f.into_response()),
                    )
                },
            );
            let fallback =
                warp::fs::file(index).map(|f: warp::fs::File| no_cache(f.into_response()));
            warp::get()
                .and(small.or(files).unify().or(fallback).unify())
                .boxed()
        }
        #[cfg(feature = "bundle")]
        Client::Embedded => warp::get()
            .and(warp::path::tail())
            .and(warp::header::optional::<String>("if-none-match"))
            .and(warp::header::optional::<String>("accept-encoding"))
            .map(
                |tail: warp::path::Tail, etag: Option<String>, accepts: Option<String>| {
                    embedded::serve(tail.as_str(), etag.as_deref(), accepts.as_deref())
                },
            )
            .boxed(),
    }
}

#[cfg(feature = "bundle")]
mod embedded {
    use std::borrow::Cow;

    use bytes::Bytes;
    use rust_embed::{EmbeddedFile, RustEmbed};
    use warp::{
        http::{HeaderValue, StatusCode, header},
        reply::Response,
    };

    use super::{accepted, forever, mark_compressed};

    #[derive(RustEmbed)]
    #[folder = "../../dist"]
    struct Dist;

    pub fn has_index() -> bool {
        Dist::get("index.html").is_some()
    }

    pub fn index_html() -> Option<String> {
        String::from_utf8(Dist::get("index.html")?.data.into_owned()).ok()
    }

    /// `path` is the request path without its leading `/`. Unknown paths get the SPA
    /// shell, like the directory variant.
    pub fn serve(path: &str, if_none_match: Option<&str>, accepts: Option<&str>) -> Response {
        let path = if path.is_empty() || path.ends_with('/') {
            Cow::Owned(format!("{path}index.html"))
        } else {
            Cow::Borrowed(path)
        };
        // The large files come compressed by the build (`Trunk.toml`).
        if let Some(file) = Dist::get(&path)
            && let Some((small, encoding)) = accepted(accepts)
                .find_map(|(end, name)| Some((Dist::get(&format!("{path}.{end}"))?, name)))
        {
            let mut r = reply(small, if_none_match);
            let h = r.headers_mut();
            if let Ok(v) = HeaderValue::from_str(file.metadata.mimetype()) {
                h.insert(header::CONTENT_TYPE, v);
            }
            mark_compressed(&mut r, encoding);
            return forever(&path, r);
        }
        match Dist::get(&path) {
            Some(file) if path != "index.html" => forever(&path, reply(file, if_none_match)),
            _ => match Dist::get("index.html") {
                Some(index) => super::no_cache(reply(index, if_none_match)),
                None => {
                    let mut r = Response::default();
                    *r.status_mut() = StatusCode::NOT_FOUND;
                    r
                }
            },
        }
    }

    fn reply(file: EmbeddedFile, if_none_match: Option<&str>) -> Response {
        let hash = file.metadata.sha256_hash();
        let etag = format!(
            "\"{}\"",
            hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let not_modified = if_none_match
            .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
        let mut r = if not_modified {
            let mut r = Response::default();
            *r.status_mut() = StatusCode::NOT_MODIFIED;
            r
        } else {
            let len = file.data.len();
            let body = match file.data {
                Cow::Borrowed(b) => Bytes::from_static(b),
                Cow::Owned(v) => Bytes::from(v),
            };
            let mut r = Response::new(body.into());
            r.headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
            r
        };
        let h = r.headers_mut();
        if let Ok(v) = HeaderValue::from_str(&etag) {
            h.insert(header::ETAG, v);
        }
        if let Ok(v) = HeaderValue::from_str(file.metadata.mimetype()) {
            h.insert(header::CONTENT_TYPE, v);
        }
        r
    }
}

#[cfg(feature = "bundle")]
pub use embedded::has_index as embedded_has_index;

#[cfg(all(test, feature = "bundle"))]
mod tests {
    use warp::http::{StatusCode, header};

    use super::{Client, routes};

    #[tokio::test]
    async fn embedded_client() {
        let filter = routes(Client::Embedded);

        let index = warp::test::request().path("/").reply(&filter).await;
        assert_eq!(index.status(), StatusCode::OK);
        assert_eq!(index.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(
            index.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );

        // Unknown paths get the SPA shell.
        let spa = warp::test::request()
            .path("/some/route")
            .reply(&filter)
            .await;
        assert_eq!(spa.status(), StatusCode::OK);
        assert_eq!(spa.body(), index.body());

        // Revalidation by ETag.
        let etag = index.headers()[header::ETAG].to_str().unwrap().to_owned();
        let again = warp::test::request()
            .path("/index.html")
            .header("if-none-match", &etag)
            .reply(&filter)
            .await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        assert!(again.body().is_empty());
    }
}

#[cfg(test)]
mod dir_tests {
    use warp::http::{StatusCode, header};

    use super::{Client, accepted, routes};

    #[test]
    fn what_browsers_take() {
        let names = |a| accepted(a).map(|(_, name)| name).collect::<Vec<_>>();
        assert_eq!(names(Some("gzip, deflate, br, zstd")), ["br", "gzip"]);
        assert_eq!(names(Some("GZIP;q=0.5, br;q=0")), ["gzip"]);
        assert!(names(Some("identity")).is_empty());
        assert!(names(None).is_empty());
    }

    #[tokio::test]
    async fn directory_client_comes_compressed() {
        let dir = std::env::temp_dir().join(format!("storykeep-static-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let wasm = "storykeep-client-1_bg.wasm";
        for (name, text) in [
            ("index.html", "page"),
            (wasm, "plain"),
            ("storykeep-client-1_bg.wasm.gz", "gz"),
            ("storykeep-client-1_bg.wasm.br", "br"),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let filter = routes(Client::Dir(dir.clone()));
        let get = async |path: &str, accepts: &str| {
            warp::test::request()
                .path(path)
                .header("accept-encoding", accepts)
                .reply(&filter)
                .await
        };
        let path = format!("/{wasm}");
        for (accepts, body) in [("gzip, br", "br"), ("gzip", "gz"), ("identity", "plain")] {
            let r = get(&path, accepts).await;
            assert_eq!(r.body(), body);
            assert_eq!(r.headers()[header::CONTENT_TYPE], "application/wasm");
            let cache = r.headers()[header::CACHE_CONTROL].to_str().unwrap();
            assert!(cache.contains("immutable"));
        }
        let r = get("/", "br").await;
        assert_eq!((r.status(), &r.body()[..]), (StatusCode::OK, &b"page"[..]));
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        // Nothing from outside the directory.
        let r = get("/../secret.js", "br").await;
        assert_ne!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!r.headers().contains_key(header::CONTENT_ENCODING));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
