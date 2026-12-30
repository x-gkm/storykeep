//! Serves the built client (`dist/`) with SPA fallback to `index.html`, either from a
//! directory or, with the `bundle` feature, from the copy embedded in the binary.
//! Never matches `/api/...` (handled before this filter).

use std::path::PathBuf;

use warp::{
    Filter, Reply,
    filters::BoxedFilter,
    http::{HeaderValue, header},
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

/// The SPA shell must be revalidated so new deploys are picked up.
fn no_cache(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

pub fn routes(client: Client) -> BoxedFilter<(Response,)> {
    match client {
        Client::Dir(dir) => {
            let index = dir.join("index.html");
            let files = warp::fs::dir(dir).map(|f: warp::fs::File| f.into_response());
            let fallback =
                warp::fs::file(index).map(|f: warp::fs::File| no_cache(f.into_response()));
            warp::get().and(files.or(fallback).unify()).boxed()
        }
        #[cfg(feature = "bundle")]
        Client::Embedded => warp::get()
            .and(warp::path::tail())
            .and(warp::header::optional::<String>("if-none-match"))
            .and(warp::header::optional::<String>("accept-encoding"))
            .map(
                |tail: warp::path::Tail, etag: Option<String>, accepts: Option<String>| {
                    let gzip = accepts.is_some_and(|a| a.contains("gzip"));
                    embedded::serve(tail.as_str(), etag.as_deref(), gzip)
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
    pub fn serve(path: &str, if_none_match: Option<&str>, gzip: bool) -> Response {
        let path = if path.is_empty() || path.ends_with('/') {
            Cow::Owned(format!("{path}index.html"))
        } else {
            Cow::Borrowed(path)
        };
        // The large files come compressed by the build (`Trunk.toml`).
        if gzip
            && let Some(small) = Dist::get(&format!("{path}.gz"))
            && let Some(file) = Dist::get(&path)
        {
            let mut r = reply(small, if_none_match);
            let h = r.headers_mut();
            if let Ok(v) = HeaderValue::from_str(file.metadata.mimetype()) {
                h.insert(header::CONTENT_TYPE, v);
            }
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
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

    /// The program's files carry a hash of what is in them in their names.
    fn forever(path: &str, mut r: Response) -> Response {
        if path.starts_with("storykeep-client-") {
            r.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
        }
        r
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
