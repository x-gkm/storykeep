//! Integration tests against the real local Postgres + S3 (`backend-services up`).
//! They fail if the services aren't reachable; `SKIP_API_TESTS=1` skips them instead.
//! Users get a random per-test prefix, so tests don't collide and can run in parallel.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use storykeep_server::{
    AppState, api,
    config::{DEFAULT_MAX_CONNECTIONS, S3Config},
    routes::{boxes::empty_trash, images::gc_orphans},
    state::connect_db,
    storage::Storage,
};
use storykeep_shared::{
    ApiError, BoxDetail, BoxItem, BoxPresence, BoxRole, BoxShare, BoxStyle, CLIENT_ID_HEADER,
    Connection, ConnectionStatus, ErrorCode, EventTicket, ImageInfo, ImageUsage, ItemContent,
    MAX_USER_IMAGE_BYTES, Me, MemoryBox, PublicUser, ServerEvent, TrashedBox, TrashedFrom,
    TrashedItem, limits,
};
use uuid::Uuid;
use warp::{
    filters::BoxedFilter,
    http::{Response, StatusCode},
    reply::Response as WarpResponse,
};

type Api = BoxedFilter<(WarpResponse,)>;

/// The server's state on the real services. Fails if they aren't reachable, unless
/// `SKIP_API_TESTS` is set: then `None` (skip).
async fn setup_state() -> Option<AppState> {
    if std::env::var_os("SKIP_API_TESTS").is_some() {
        eprintln!("SKIP_API_TESTS is set; skipping");
        return None;
    }
    const HINT: &str = "the API tests need Postgres and S3 running (`backend-services up`, \
                        or set SKIP_API_TESTS=1 to go without them)";
    let url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| panic!("DATABASE_URL is not set: {HINT}"));
    let db = connect_db(&url, DEFAULT_MAX_CONNECTIONS)
        .await
        .unwrap_or_else(|e| panic!("Postgres unreachable ({e:#}): {HINT}"));
    let s3 = S3Config::from_env().unwrap_or_else(|e| panic!("S3 not configured ({e:#}): {HINT}"));
    let storage = Storage::new(&s3).await.expect("s3 client");
    storage
        .ensure_bucket()
        .await
        .unwrap_or_else(|e| panic!("S3 unreachable ({e:#}): {HINT}"));
    Some(AppState {
        db,
        storage,
        cookie_secure: false,
        trust_proxy: true,
        events: Default::default(),
        limiter: Default::default(),
    })
}

async fn setup() -> Option<Api> {
    setup_state().await.map(api)
}

macro_rules! setup_or_skip {
    () => {
        match setup().await {
            Some(api) => api,
            None => return,
        }
    };
}

fn prefix() -> String {
    Uuid::new_v4().simple().to_string()[..10].to_owned()
}

/// A logged-in (or anonymous) test client.
struct Client<'a> {
    api: &'a Api,
    cookie: Option<String>,
    csrf: bool,
}

struct Resp {
    status: StatusCode,
    headers: warp::http::HeaderMap,
    body: bytes::Bytes,
}

impl Resp {
    fn json<T: DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "bad json ({e}) status {}: {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn error(&self) -> ApiError {
        self.json()
    }

    #[track_caller]
    fn expect(self, status: StatusCode) -> Self {
        assert_eq!(
            self.status,
            status,
            "body: {}",
            String::from_utf8_lossy(&self.body)
        );
        self
    }
}

impl From<Response<bytes::Bytes>> for Resp {
    fn from(r: Response<bytes::Bytes>) -> Self {
        let (parts, body) = r.into_parts();
        Resp {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }
}

impl<'a> Client<'a> {
    fn anon(api: &'a Api) -> Self {
        Self {
            api,
            cookie: None,
            csrf: true,
        }
    }

    fn req(&self, method: &str, path: &str) -> warp::test::RequestBuilder {
        let mut r = warp::test::request().method(method).path(path);
        if let Some(c) = &self.cookie {
            r = r.header("cookie", format!("sk_session={c}"));
        }
        if self.csrf && method != "GET" {
            r = r.header("x-requested-with", "storykeep");
        }
        r
    }

    async fn send(&mut self, r: warp::test::RequestBuilder) -> Resp {
        let resp: Resp = r.reply(self.api).await.into();
        for v in resp.headers.get_all("set-cookie") {
            let v = v.to_str().unwrap();
            if let Some(rest) = v.strip_prefix("sk_session=") {
                let token = rest.split(';').next().unwrap();
                self.cookie = (!token.is_empty()).then(|| token.to_owned());
            }
        }
        resp
    }

    async fn get(&mut self, path: &str) -> Resp {
        let r = self.req("GET", path);
        self.send(r).await
    }

    async fn post<T: Serialize>(&mut self, path: &str, body: &T) -> Resp {
        let r = self.req("POST", path).json(body);
        self.send(r).await
    }

    async fn patch<T: Serialize>(&mut self, path: &str, body: &T) -> Resp {
        let r = self.req("PATCH", path).json(body);
        self.send(r).await
    }

    async fn put<T: Serialize>(&mut self, path: &str, body: &T) -> Resp {
        let r = self.req("PUT", path).json(body);
        self.send(r).await
    }

    async fn empty(&mut self, method: &str, path: &str) -> Resp {
        let r = self.req(method, path);
        self.send(r).await
    }

    async fn register(api: &'a Api, prefix: &str, name: &str) -> (Self, Me) {
        let mut c = Self::anon(api);
        let me: Me = c
            .post(
                "/api/auth/register",
                &json!({
                    "username": format!("{prefix}_{name}"),
                    "password": "correct horse",
                    "display_name": name,
                    "find_name": format!("{prefix} {name}"),
                }),
            )
            .await
            .expect(StatusCode::CREATED)
            .json();
        assert!(c.cookie.is_some());
        (c, me)
    }

    async fn create_box(&mut self, name: &str) -> MemoryBox {
        self.post("/api/boxes", &json!({ "name": name }))
            .await
            .expect(StatusCode::CREATED)
            .json()
    }

    async fn upload(&mut self, filename: &str, data: &[u8]) -> Resp {
        let boundary = "----storykeep-test-boundary";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let r = self
            .req("POST", "/api/images")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        self.send(r).await
    }
}

/// Connects `a` and `b` (a requests, b accepts).
async fn connect(a: &mut Client<'_>, b: &mut Client<'_>, b_find: &str) -> Connection {
    let req: Connection = a
        .post("/api/connections", &json!({ "find_name": b_find }))
        .await
        .expect(StatusCode::CREATED)
        .json();
    b.empty("POST", &format!("/api/connections/{}/accept", req.id))
        .await
        .expect(StatusCode::OK)
        .json()
}

/// A valid 1x1 PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0x0f, 0x00, 0x00,
    0x01, 0x01, 0x00, 0x05, 0x18, 0xd8, 0x4e, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

// ---------------------------------------------------------------------------

#[tokio::test]
async fn health_is_public() {
    let api = setup_or_skip!();
    let mut c = Client::anon(&api);
    let r = c.get("/api/health").await.expect(StatusCode::OK);
    assert_eq!(&r.body[..], b"ok");
    let r = c
        .get("/api/does-not-exist")
        .await
        .expect(StatusCode::NOT_FOUND);
    assert_eq!(r.error().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn register_login_logout_me() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut c, me) = Client::register(&api, &p, "alice").await;
    assert_eq!(me.username, format!("{p}_alice"));
    assert_eq!(me.find_name, format!("{p} alice"));

    // Cookie attributes.
    let r = c.get("/api/me").await.expect(StatusCode::OK);
    let set = r.headers["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Path=/"));
    assert!(set.contains("Max-Age=2592000") && !set.contains("Secure"));
    assert_eq!(r.json::<Me>(), me);

    // Logout clears the session.
    let old_cookie = c.cookie.clone();
    let r = c
        .empty("POST", "/api/auth/logout")
        .await
        .expect(StatusCode::NO_CONTENT);
    assert!(
        r.headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert!(c.cookie.is_none());
    c.cookie = old_cookie; // the old token must no longer work
    let r = c.get("/api/me").await.expect(StatusCode::UNAUTHORIZED);
    assert_eq!(r.error().code, ErrorCode::Unauthorized);

    // Login is case-insensitive on username; wrong password and unknown user look the same.
    let mut c = Client::anon(&api);
    let bad = c
        .post(
            "/api/auth/login",
            &json!({"username": format!("{p}_alice"), "password": "wrong password"}),
        )
        .await
        .expect(StatusCode::UNAUTHORIZED)
        .error();
    let unknown = c
        .post(
            "/api/auth/login",
            &json!({"username": format!("{p}_nobody"), "password": "wrong password"}),
        )
        .await
        .expect(StatusCode::UNAUTHORIZED)
        .error();
    assert_eq!(bad, unknown);
    let logged: Me = c
        .post(
            "/api/auth/login",
            &json!({"username": format!("{p}_ALICE"), "password": "correct horse"}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(logged.id, me.id);
    c.get("/api/me").await.expect(StatusCode::OK);

    // PATCH /me trims.
    let upd: Me = c
        .patch("/api/me", &json!({"display_name": "  Alice A.  "}))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(upd.display_name, "Alice A.");
}

#[tokio::test]
async fn duplicate_username_and_find_name_conflict() {
    let api = setup_or_skip!();
    let p = prefix();
    Client::register(&api, &p, "bob").await;
    let mut c = Client::anon(&api);
    let r = c
        .post(
            "/api/auth/register",
            &json!({
                "username": format!("{p}_BOB"),
                "password": "correct horse",
                "display_name": "Bob 2",
                "find_name": format!("{p} other"),
            }),
        )
        .await
        .expect(StatusCode::CONFLICT);
    assert_eq!(r.error().code, ErrorCode::Conflict);
    let r = c
        .post(
            "/api/auth/register",
            &json!({
                "username": format!("{p}_bob2"),
                "password": "correct horse",
                "display_name": "Bob 2",
                "find_name": format!("{p} BOB"),
            }),
        )
        .await
        .expect(StatusCode::CONFLICT);
    assert!(r.error().message.contains("find_name"));
    // Nor one that only looks the same.
    c.post(
        "/api/auth/register",
        &json!({
            "username": format!("{p}_bob3"),
            "password": "correct horse",
            "display_name": "Bob 3",
            "find_name": format!("{p}   bob"),
        }),
    )
    .await
    .expect(StatusCode::CONFLICT);
    // Validation.
    c.post(
        "/api/auth/register",
        &json!({"username": "x", "password": "correct horse", "display_name": "x", "find_name": "xyz"}),
    )
    .await
    .expect(StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn csrf_header_required() {
    let api = setup_or_skip!();
    let p = prefix();
    let mut anon = Client::anon(&api);
    anon.csrf = false;
    let r = anon
        .post(
            "/api/auth/register",
            &json!({"username": format!("{p}_eve"), "password": "correct horse",
                    "display_name": "Eve", "find_name": format!("{p} eve")}),
        )
        .await
        .expect(StatusCode::FORBIDDEN);
    assert_eq!(r.error().code, ErrorCode::Forbidden);

    let (mut c, _) = Client::register(&api, &p, "carol").await;
    c.csrf = false;
    c.post("/api/boxes", &json!({"name": "nope"}))
        .await
        .expect(StatusCode::FORBIDDEN);
    // Wrong value is rejected too.
    let r = c
        .req("POST", "/api/boxes")
        .header("x-requested-with", "XMLHttpRequest")
        .json(&json!({"name": "nope"}));
    c.send(r).await.expect(StatusCode::FORBIDDEN);
    // GET doesn't need it.
    c.get("/api/boxes").await.expect(StatusCode::OK);
}

#[tokio::test]
async fn connections_request_accept_and_mutual() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut a, a_me) = Client::register(&api, &p, "anna").await;
    let (mut b, b_me) = Client::register(&api, &p, "ben").await;
    let (mut c, _) = Client::register(&api, &p, "cleo").await;

    // Find by find_name (case-insensitive, exact).
    let found: PublicUser = a
        .get(&format!("/api/users/find?name={p}%20BEN"))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(found.id, b_me.id);
    a.get(&format!("/api/users/find?name={p}%20be"))
        .await
        .expect(StatusCode::NOT_FOUND);

    // Self → 400, unknown → 404.
    a.post(
        "/api/connections",
        &json!({"find_name": format!("{p} anna")}),
    )
    .await
    .expect(StatusCode::BAD_REQUEST);
    a.post(
        "/api/connections",
        &json!({"find_name": format!("{p} nobody")}),
    )
    .await
    .expect(StatusCode::NOT_FOUND);

    // a → b request.
    let req: Connection = a
        .post(
            "/api/connections",
            &json!({"find_name": format!("{p} Ben")}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(req.status, ConnectionStatus::Pending);
    assert!(req.outgoing);
    assert_eq!(req.user.id, b_me.id);
    // Duplicate → 409.
    a.post(
        "/api/connections",
        &json!({"find_name": format!("{p} ben")}),
    )
    .await
    .expect(StatusCode::CONFLICT);
    // Requester can't accept; stranger can't see it.
    a.empty("POST", &format!("/api/connections/{}/accept", req.id))
        .await
        .expect(StatusCode::FORBIDDEN);
    c.empty("POST", &format!("/api/connections/{}/accept", req.id))
        .await
        .expect(StatusCode::NOT_FOUND);

    let b_list: Vec<Connection> = b
        .get("/api/connections")
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(b_list.len(), 1);
    assert!(!b_list[0].outgoing);
    assert_eq!(b_list[0].user.id, a_me.id);

    let acc: Connection = b
        .empty("POST", &format!("/api/connections/{}/accept", req.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(acc.status, ConnectionStatus::Accepted);
    a.post(
        "/api/connections",
        &json!({"find_name": format!("{p} ben")}),
    )
    .await
    .expect(StatusCode::CONFLICT);

    // Mutual: c → a pending, then a → c auto-accepts.
    c.post(
        "/api/connections",
        &json!({"find_name": format!("{p} anna")}),
    )
    .await
    .expect(StatusCode::CREATED);
    let mutual: Connection = a
        .post(
            "/api/connections",
            &json!({"find_name": format!("{p} cleo")}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(mutual.status, ConnectionStatus::Accepted);
    assert!(!mutual.outgoing);

    let a_list: Vec<Connection> = a
        .get("/api/connections")
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(a_list.len(), 2);
    assert!(
        a_list
            .iter()
            .all(|c| c.status == ConnectionStatus::Accepted)
    );

    // Delete from either side.
    b.empty("DELETE", &format!("/api/connections/{}", req.id))
        .await
        .expect(StatusCode::NO_CONTENT);
    let a_list: Vec<Connection> = a
        .get("/api/connections")
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(a_list.len(), 1);
}

#[tokio::test]
async fn box_crud_and_appearance_validation() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut a, a_me) = Client::register(&api, &p, "olga").await;
    let (mut stranger, _) = Client::register(&api, &p, "sam").await;

    let b: MemoryBox = a
        .post(
            "/api/boxes",
            &json!({
                "name": "  Summer 2025  ",
                "style": "peaked",
                "appearance": {"metallic": 0.9, "roughness": 0.2}
            }),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(b.name, "Summer 2025");
    assert_eq!(b.style, BoxStyle::Peaked);
    assert_eq!(b.role, BoxRole::Owner);
    assert_eq!(b.owner.id, a_me.id);
    assert_eq!(b.appearance.metallic, 0.9);
    assert_eq!(b.item_count, 0);

    // Invalid appearance / name / style.
    let r = a
        .post(
            "/api/boxes",
            &json!({"name": "bad", "appearance": {"roughness": 0.0}}),
        )
        .await
        .expect(StatusCode::BAD_REQUEST);
    assert!(r.error().message.contains("roughness"));
    a.post("/api/boxes", &json!({"name": "   "}))
        .await
        .expect(StatusCode::BAD_REQUEST);
    a.post("/api/boxes", &json!({"name": "x", "style": "pyramid"}))
        .await
        .expect(StatusCode::BAD_REQUEST);
    a.post("/api/boxes", &json!({"name": "x".repeat(81)}))
        .await
        .expect(StatusCode::BAD_REQUEST);
    a.patch(
        &format!("/api/boxes/{}", b.id),
        &json!({"appearance": {"metallic": 2.0}}),
    )
    .await
    .expect(StatusCode::BAD_REQUEST);

    // Update.
    let upd: MemoryBox = a
        .patch(
            &format!("/api/boxes/{}", b.id),
            &json!({"name": "Renamed", "style": "chest"}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(upd.name, "Renamed");
    assert_eq!(upd.style, BoxStyle::Chest);
    assert_eq!(upd.appearance, b.appearance);
    assert!(upd.updated_at >= b.updated_at);

    let list: Vec<MemoryBox> = a.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(list.len(), 1);
    let detail: BoxDetail = a
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(detail.memory_box.name, "Renamed");
    assert!(detail.items.is_empty());

    // Stranger sees nothing (404, not 403).
    stranger
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NOT_FOUND);
    stranger
        .patch(&format!("/api/boxes/{}", b.id), &json!({"name": "pwn"}))
        .await
        .expect(StatusCode::NOT_FOUND);
    stranger
        .empty("DELETE", &format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NOT_FOUND);

    // Delete.
    a.empty("DELETE", &format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NO_CONTENT);
    a.get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sharing_requires_connection_and_contributor_permissions() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, owner_me) = Client::register(&api, &p, "olivia").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "fred").await;

    let b = owner.create_box("Shared box").await;
    let share_url = format!("/api/boxes/{}/shares/{}", b.id, friend_me.id);

    // Not connected yet → 403; pending isn't enough either.
    let r = owner
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::FORBIDDEN);
    assert_eq!(r.error().code, ErrorCode::Forbidden);
    let pending: Connection = owner
        .post(
            "/api/connections",
            &json!({"find_name": format!("{p} fred")}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    owner
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::FORBIDDEN);
    friend
        .empty("POST", &format!("/api/connections/{}/accept", pending.id))
        .await
        .expect(StatusCode::OK);

    owner
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::NO_CONTENT);
    owner
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::NO_CONTENT); // idempotent

    let detail: BoxDetail = owner
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(
        detail.shared_with,
        vec![BoxShare {
            user: PublicUser {
                id: friend_me.id,
                display_name: "fred".into()
            },
            role: BoxRole::Contributor,
        }]
    );

    // Friend sees it as contributor.
    let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].role, BoxRole::Contributor);
    // There is no visiting other people's rooms.
    friend
        .get(&format!("/api/users/{}/boxes", owner_me.id))
        .await
        .expect(StatusCode::NOT_FOUND);
    let fd: BoxDetail = friend
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert!(fd.shared_with.is_empty(), "only filled for the owner");

    // A contributor can't edit/delete/share the box.
    friend
        .patch(
            &format!("/api/boxes/{}", b.id),
            &json!({"name": "mine now"}),
        )
        .await
        .expect(StatusCode::FORBIDDEN);
    friend
        .empty("DELETE", &format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::FORBIDDEN);
    friend
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::FORBIDDEN);

    // They can add items and edit their own.
    let item: storykeep_shared::BoxItem = friend
        .post(
            &format!("/api/boxes/{}/items", b.id),
            &json!({"kind": "note", "title": " Hi ", "body": "from fred"}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(item.author.id, friend_me.id);
    assert_eq!(
        item.content,
        ItemContent::Note {
            title: "Hi".into(),
            body: "from fred".into()
        }
    );
    let upd: storykeep_shared::BoxItem = friend
        .patch(
            &format!("/api/boxes/{}/items/{}", b.id, item.id),
            &json!({"body": "edited"}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert!(matches!(upd.content, ItemContent::Note { ref body, .. } if body == "edited"));

    // They can't edit the owner's item; the owner can edit theirs.
    let owner_item: storykeep_shared::BoxItem = owner
        .post(
            &format!("/api/boxes/{}/items", b.id),
            &json!({"kind": "note", "title": "Owner note", "body": ""}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    friend
        .patch(
            &format!("/api/boxes/{}/items/{}", b.id, owner_item.id),
            &json!({"title": "hacked"}),
        )
        .await
        .expect(StatusCode::FORBIDDEN);
    friend
        .empty(
            "DELETE",
            &format!("/api/boxes/{}/items/{}", b.id, owner_item.id),
        )
        .await
        .expect(StatusCode::FORBIDDEN);

    // ... but they can move any item (a shared box is one box).
    assert_eq!(owner_item.transform, None);
    let moved: storykeep_shared::BoxItem = friend
        .put(
            &format!("/api/boxes/{}/items/{}/transform", b.id, owner_item.id),
            &json!({"x": 0.25, "y": -0.1, "rotation": 0.5, "scale": 1.5, "layer": 3}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(
        moved.transform,
        Some(storykeep_shared::ItemTransform {
            x: 0.25,
            y: -0.1,
            rotation: 0.5,
            scale: 1.5,
            layer: 3,
            surface: storykeep_shared::ItemSurface::Floor,
        })
    );
    // Walls and the lid hold things too.
    let hung: storykeep_shared::BoxItem = friend
        .put(
            &format!("/api/boxes/{}/items/{}/transform", b.id, owner_item.id),
            &json!({"x": 0.1, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 4,
                    "surface": "back"}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(
        hung.transform.map(|t| t.surface),
        Some(storykeep_shared::ItemSurface::Back)
    );
    // Things on top of the lid come with the box itself (they show while it is shut).
    let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert!(list[0].on_lid.is_empty());
    friend
        .put(
            &format!("/api/boxes/{}/items/{}/transform", b.id, owner_item.id),
            &json!({"x": 0.0, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 5,
                    "surface": "lid_top"}),
        )
        .await
        .expect(StatusCode::OK);
    let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(
        list[0].on_lid.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![owner_item.id]
    );
    friend
        .put(
            &format!("/api/boxes/{}/items/{}/transform", b.id, owner_item.id),
            &json!({"x": 2.0, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 0}),
        )
        .await
        .expect(StatusCode::BAD_REQUEST);
    // Items can be created already placed.
    let placed: storykeep_shared::BoxItem = owner
        .post(
            &format!("/api/boxes/{}/items", b.id),
            &json!({"kind": "note", "title": "Placed", "body": "",
                    "transform": {"x": -0.2, "y": 0.2, "rotation": 0.0, "scale": 1.0, "layer": 1}}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(placed.transform.map(|t| t.layer), Some(1));
    owner
        .empty("DELETE", &format!("/api/boxes/{}/items/{}", b.id, item.id))
        .await
        .expect(StatusCode::NO_CONTENT);

    // They can take the box off their own table, but not unshare it from others.
    friend
        .empty(
            "DELETE",
            &format!("/api/boxes/{}/shares/{}", b.id, owner_me.id),
        )
        .await
        .expect(StatusCode::FORBIDDEN);
    friend
        .empty("DELETE", &share_url)
        .await
        .expect(StatusCode::NO_CONTENT);
    friend
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NOT_FOUND);
    let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert!(list.is_empty());
    let detail: BoxDetail = owner
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert!(detail.shared_with.is_empty());
    // Once gone, they can't do it again (404); the owner can share it again.
    friend
        .empty("DELETE", &share_url)
        .await
        .expect(StatusCode::NOT_FOUND);
    owner
        .put(&share_url, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::NO_CONTENT);

    // Deleting the connection removes the share.
    friend
        .empty("DELETE", &format!("/api/connections/{}", pending.id))
        .await
        .expect(StatusCode::NO_CONTENT);
    friend
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::NOT_FOUND);
    let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert!(list.is_empty());
}

#[tokio::test]
async fn image_upload_fetch_and_permissions() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, _) = Client::register(&api, &p, "iris").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "felix").await;
    let (mut stranger, _) = Client::register(&api, &p, "steve").await;
    connect(&mut owner, &mut friend, &format!("{p} felix")).await;

    // Upload (the filename/part content-type lie; type is sniffed).
    let info: ImageInfo = owner
        .upload("photo.jpg", TINY_PNG)
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(info.content_type, "image/png");
    assert_eq!(info.size_bytes, TINY_PNG.len() as i64);
    assert_eq!((info.width, info.height), (Some(1), Some(1)));
    assert_eq!(info.url, format!("/api/images/{}", info.id));

    // Non-image → 415; anonymous → 401; no CSRF → 403.
    let r = owner
        .upload("x.png", b"definitely not an image")
        .await
        .expect(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(r.error().code, ErrorCode::UnsupportedMediaType);
    Client::anon(&api)
        .upload("x.png", TINY_PNG)
        .await
        .expect(StatusCode::UNAUTHORIZED);
    owner.csrf = false;
    owner
        .upload("x.png", TINY_PNG)
        .await
        .expect(StatusCode::FORBIDDEN);
    owner.csrf = true;

    // Uploader can fetch it.
    let r = owner.get(&info.url).await.expect(StatusCode::OK);
    assert_eq!(&r.body[..], TINY_PNG);
    assert_eq!(r.headers["content-type"], "image/png");
    assert_eq!(
        r.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );

    // Nobody else can, until it's in a box they can see.
    friend.get(&info.url).await.expect(StatusCode::NOT_FOUND);
    stranger.get(&info.url).await.expect(StatusCode::NOT_FOUND);

    let b = owner.create_box("Photos").await;
    // Others can't attach my image.
    let fb = friend.create_box("Friend's").await;
    friend
        .post(
            &format!("/api/boxes/{}/items", fb.id),
            &json!({"kind": "image", "image_id": info.id}),
        )
        .await
        .expect(StatusCode::BAD_REQUEST);

    let item: storykeep_shared::BoxItem = owner
        .post(
            &format!("/api/boxes/{}/items", b.id),
            &json!({"kind": "image", "image_id": info.id, "caption": " beach "}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    match &item.content {
        ItemContent::Image { image, caption } => {
            assert_eq!(image, &info);
            assert_eq!(caption, "beach");
        }
        other => panic!("unexpected {other:?}"),
    }
    owner
        .put(
            &format!("/api/boxes/{}/shares/{}", b.id, friend_me.id),
            &json!({ "role": "contributor" }),
        )
        .await
        .expect(StatusCode::NO_CONTENT);

    let r = friend.get(&info.url).await.expect(StatusCode::OK);
    assert_eq!(&r.body[..], TINY_PNG);
    stranger.get(&info.url).await.expect(StatusCode::NOT_FOUND);
    Client::anon(&api)
        .get(&info.url)
        .await
        .expect(StatusCode::UNAUTHORIZED);

    let detail: BoxDetail = friend
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(detail.items.len(), 1);
    assert_eq!(detail.memory_box.item_count, 1);

    // Caption update.
    let upd: storykeep_shared::BoxItem = owner
        .patch(
            &format!("/api/boxes/{}/items/{}", b.id, item.id),
            &json!({"caption": "sunset", "title": "ignored"}),
        )
        .await
        .expect(StatusCode::OK)
        .json();
    assert!(matches!(upd.content, ItemContent::Image { ref caption, .. } if caption == "sunset"));

    // Unsharing revokes image access.
    owner
        .empty(
            "DELETE",
            &format!("/api/boxes/{}/shares/{}", b.id, friend_me.id),
        )
        .await
        .expect(StatusCode::NO_CONTENT);
    friend.get(&info.url).await.expect(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn oversized_upload_is_rejected() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut c, _) = Client::register(&api, &p, "big").await;
    let mut data = TINY_PNG.to_vec();
    data.resize(storykeep_shared::MAX_IMAGE_BYTES + 1, 0);
    let r = c
        .upload("big.png", &data)
        .await
        .expect(StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.error().code, ErrorCode::PayloadTooLarge);
}

#[tokio::test]
async fn bad_json_and_unknown_ids() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut c, _) = Client::register(&api, &p, "dora").await;
    let r = c.req("POST", "/api/boxes").body("{not json");
    let r = c.send(r).await.expect(StatusCode::BAD_REQUEST);
    assert_eq!(r.error().code, ErrorCode::BadRequest);
    c.get(&format!("/api/boxes/{}", Uuid::new_v4()))
        .await
        .expect(StatusCode::NOT_FOUND);
    c.get("/api/boxes/not-a-uuid")
        .await
        .expect(StatusCode::NOT_FOUND);
    let v: Value = c
        .get(&format!("/api/images/{}", Uuid::new_v4()))
        .await
        .expect(StatusCode::NOT_FOUND)
        .json();
    assert_eq!(v["code"], "not_found");
}

#[tokio::test]
async fn placement_is_per_user() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, _) = Client::register(&api, &p, "pia").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "pete").await;
    let (mut stranger, _) = Client::register(&api, &p, "sam").await;
    connect(&mut owner, &mut friend, &format!("{p} pete")).await;

    let b = owner.create_box("Movable").await;
    assert_eq!(b.placement, None);
    let url = format!("/api/boxes/{}/placement", b.id);
    let spot = json!({"x": 1.5, "z": -2.0, "rotation": 0.75});

    owner.put(&url, &spot).await.expect(StatusCode::NO_CONTENT);
    let mine: MemoryBox = owner
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(StatusCode::OK)
        .json();
    let placed = mine.placement.expect("placed");
    assert_eq!((placed.x, placed.z, placed.rotation), (1.5, -2.0, 0.75));

    // Invalid placements and boxes you can't see.
    owner
        .put(&url, &json!({"x": 1000.0, "z": 0.0, "rotation": 0.0}))
        .await
        .expect(StatusCode::BAD_REQUEST);
    stranger
        .put(&url, &spot)
        .await
        .expect(StatusCode::NOT_FOUND);

    // A friend arranges their own table without moving the box on the owner's.
    owner
        .put(
            &format!("/api/boxes/{}/shares/{}", b.id, friend_me.id),
            &json!({ "role": "contributor" }),
        )
        .await
        .expect(StatusCode::NO_CONTENT);
    let theirs: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(theirs[0].placement, None);
    friend
        .put(&url, &json!({"x": -3.0, "z": 0.5, "rotation": 0.0}))
        .await
        .expect(StatusCode::NO_CONTENT);
    let theirs: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(theirs[0].placement.map(|p| p.x), Some(-3.0));
    let mine: Vec<MemoryBox> = owner.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(mine[0].placement.map(|p| p.x), Some(1.5));

    // Back to automatic layout.
    owner
        .empty("DELETE", &url)
        .await
        .expect(StatusCode::NO_CONTENT);
    let mine: Vec<MemoryBox> = owner.get("/api/boxes").await.expect(StatusCode::OK).json();
    assert_eq!(mine[0].placement, None);
}

/// Next event on a socket (fails after a few seconds without one).
async fn next_event(ws: &mut warp::test::WsClient) -> ServerEvent {
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ws.recv())
        .await
        .expect("no event within 5 s")
        .expect("socket closed");
    serde_json::from_str(msg.to_str().expect("text frame")).expect("event json")
}

#[tokio::test]
async fn live_events_reach_the_other_side_but_not_the_sender() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut alice, _) = Client::register(&api, &p, "alice").await;
    let (mut bob, bob_me) = Client::register(&api, &p, "bob").await;

    // No ticket, no socket; a ticket opens one socket only.
    assert!(
        warp::test::ws()
            .path("/api/events/socket?ticket=nope")
            .handshake(api.clone())
            .await
            .is_err()
    );
    let ticket: EventTicket = alice
        .empty("POST", "/api/events/ticket")
        .await
        .expect(StatusCode::OK)
        .json();
    let path = format!("/api/events/socket?ticket={}", ticket.ticket);
    let mut ws = warp::test::ws()
        .path(&path)
        .handshake(api.clone())
        .await
        .expect("handshake");
    assert!(
        warp::test::ws()
            .path(&path)
            .handshake(api.clone())
            .await
            .is_err()
    );
    let ServerEvent::Hello { client_id } = next_event(&mut ws).await else {
        panic!("expected hello first");
    };

    // Bob asks: Alice hears of it.
    let req: Connection = bob
        .post(
            "/api/connections",
            &json!({ "find_name": format!("{p} alice") }),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(next_event(&mut ws).await, ServerEvent::Connections);

    // Alice accepts from this socket's tab: not echoed back to it.
    let r = alice
        .req("POST", &format!("/api/connections/{}/accept", req.id))
        .header(CLIENT_ID_HEADER, client_id.to_string());
    alice.send(r).await.expect(StatusCode::OK);

    // Bob shares a box: it comes onto Alice's table (the next event, so the accept
    // above wasn't echoed).
    let b = bob.create_box("Shared").await;
    let me: Me = alice.get("/api/me").await.expect(StatusCode::OK).json();
    bob.put(
        &format!("/api/boxes/{}/shares/{}", b.id, me.id),
        &json!({ "role": "contributor" }),
    )
    .await
    .expect(StatusCode::NO_CONTENT);
    assert_eq!(next_event(&mut ws).await, ServerEvent::Boxes);

    // What Bob puts in it and how he restyles it show up live.
    let item: BoxItem = bob
        .post(
            &format!("/api/boxes/{}/items", b.id),
            &json!({ "kind": "note", "title": "Hi", "body": "" }),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    assert_eq!(
        next_event(&mut ws).await,
        ServerEvent::ItemCreated { item: item.clone() }
    );
    bob.patch(
        &format!("/api/boxes/{}", b.id),
        &json!({ "name": "Renamed" }),
    )
    .await
    .expect(StatusCode::OK);
    let ServerEvent::BoxUpdated { memory_box } = next_event(&mut ws).await else {
        panic!("expected the box update");
    };
    assert_eq!(memory_box.name, "Renamed");
    assert_eq!(memory_box.owner.id, bob_me.id);

    // Logging out closes the socket.
    alice
        .empty("POST", "/api/auth/logout")
        .await
        .expect(StatusCode::NO_CONTENT);
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), ws.recv())
        .await
        .expect("socket still open after logout");
    assert!(closed.is_err() || closed.is_ok_and(|m| m.is_close()));
}

#[tokio::test]
async fn disconnecting_forgets_where_shared_boxes_stood() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, _) = Client::register(&api, &p, "olivia").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "fred").await;
    let b = owner.create_box("Shared").await;
    let mine = friend.create_box("Fred's own").await;
    let share = format!("/api/boxes/{}/shares/{}", b.id, friend_me.id);
    let find = format!("{p} fred");
    let spot = json!({ "x": 1.0, "z": 1.0, "rotation": 0.0 });

    let conn = connect(&mut owner, &mut friend, &find).await;
    owner
        .put(&share, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::NO_CONTENT);
    for id in [b.id, mine.id] {
        friend
            .put(&format!("/api/boxes/{id}/placement"), &spot)
            .await
            .expect(StatusCode::NO_CONTENT);
    }
    owner
        .empty("DELETE", &format!("/api/connections/{}", conn.id))
        .await
        .expect(StatusCode::NO_CONTENT);

    connect(&mut owner, &mut friend, &find).await;
    owner
        .put(&share, &json!({ "role": "contributor" }))
        .await
        .expect(StatusCode::NO_CONTENT);
    let boxes: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(StatusCode::OK).json();
    let placed = |id| boxes.iter().find(|x| x.id == id).unwrap().placement;
    assert!(placed(b.id).is_none());
    // Only the shared box: Fred's own stays where he put it.
    assert!(placed(mine.id).is_some());
}

#[tokio::test]
async fn login_attempts_are_limited_per_address_and_account() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut alice, _) = Client::register(&api, &p, "alice").await;
    let try_login = async |from: &str, password: &str| {
        let mut c = Client::anon(&api);
        let r = c
            .req("POST", "/api/auth/login")
            .header("x-forwarded-for", from)
            .json(&json!({ "username": format!("{p}_alice"), "password": password }));
        c.send(r).await
    };
    // One that works starts the count over.
    for round in 0..2 {
        for _ in 0..9 {
            try_login("10.1.1.1", "wrong password")
                .await
                .expect(StatusCode::UNAUTHORIZED);
        }
        if round == 0 {
            try_login("10.1.1.1", "correct horse")
                .await
                .expect(StatusCode::OK);
        }
    }
    try_login("10.1.1.1", "wrong password")
        .await
        .expect(StatusCode::UNAUTHORIZED);
    let r = try_login("10.1.1.1", "correct horse")
        .await
        .expect(StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key("retry-after"));
    assert_eq!(r.error().code, ErrorCode::TooManyRequests);
    // The address is what our proxy says, not what the client claims; Alice can still log
    // in from elsewhere, and stays logged in.
    try_login("10.9.9.9, 10.1.1.1", "correct horse")
        .await
        .expect(StatusCode::TOO_MANY_REQUESTS);
    try_login("10.2.2.2", "correct horse")
        .await
        .expect(StatusCode::OK);
    alice.get("/api/me").await.expect(StatusCode::OK);
}

#[tokio::test]
async fn looking_people_up_is_limited() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut alice, _) = Client::register(&api, &p, "alice").await;
    for _ in 0..60 {
        alice
            .get("/api/users/find?name=nobody-at-all")
            .await
            .expect(StatusCode::NOT_FOUND);
    }
    alice
        .get("/api/users/find?name=nobody-at-all")
        .await
        .expect(StatusCode::TOO_MANY_REQUESTS);
    alice
        .post("/api/connections", &json!({ "find_name": "nobody" }))
        .await
        .expect(StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_new_display_name_reaches_connections_live() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut alice, _) = Client::register(&api, &p, "alice").await;
    let (mut bob, _) = Client::register(&api, &p, "bob").await;
    connect(&mut bob, &mut alice, &format!("{p} alice")).await;
    let ticket: EventTicket = alice
        .empty("POST", "/api/events/ticket")
        .await
        .expect(StatusCode::OK)
        .json();
    let mut ws = warp::test::ws()
        .path(&format!("/api/events/socket?ticket={}", ticket.ticket))
        .handshake(api.clone())
        .await
        .expect("handshake");
    assert!(matches!(
        next_event(&mut ws).await,
        ServerEvent::Hello { .. }
    ));
    bob.patch("/api/me", &json!({ "display_name": "Robert" }))
        .await
        .expect(StatusCode::OK);
    assert_eq!(next_event(&mut ws).await, ServerEvent::Connections);
    assert_eq!(next_event(&mut ws).await, ServerEvent::Boxes);
    let conns: Vec<Connection> = alice
        .get("/api/connections")
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(conns[0].user.display_name, "Robert");
}

#[tokio::test]
async fn image_gc_tries_again_when_the_store_fails() {
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let p = prefix();
    let (mut alice, _) = Client::register(&api, &p, "alice").await;
    let img: ImageInfo = alice
        .upload("a.png", TINY_PNG)
        .await
        .expect(StatusCode::CREATED)
        .json();
    sqlx::query("UPDATE images SET created_at = now() - interval '2 days' WHERE id = $1")
        .bind(img.id)
        .execute(&state.db)
        .await
        .unwrap();
    let left = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM images WHERE id = $1")
            .bind(img.id)
            .fetch_one(&state.db)
            .await
            .unwrap()
    };
    let day = std::time::Duration::from_secs(24 * 60 * 60);

    // A store nobody answers at.
    let mut s3 = S3Config::from_env().unwrap();
    s3.endpoint = "http://127.0.0.1:9".to_owned();
    let broken = AppState {
        storage: Storage::new(&s3).await.unwrap(),
        ..state.clone()
    };
    gc_orphans(&broken, day).await.unwrap();
    assert_eq!(left().await, 1);

    gc_orphans(&state, day).await.unwrap();
    assert_eq!(left().await, 0);
}

#[tokio::test]
async fn share_roles_decide_what_a_friend_may_do() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, owner_me) = Client::register(&api, &p, "olivia").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "fred").await;
    connect(&mut owner, &mut friend, &format!("{p} fred")).await;
    let b = owner.create_box("Shared").await;
    let url = format!("/api/boxes/{}", b.id);
    let items = format!("{url}/items");
    let share = format!("{url}/shares/{}", friend_me.id);
    let note = json!({"kind": "note", "title": "n", "body": ""});
    let spot = json!({"x": 0.1, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 1});
    let theirs: BoxItem = owner
        .post(&items, &note)
        .await
        .expect(StatusCode::CREATED)
        .json();

    // Only the three roles, and always one of them.
    for bad in [json!({"role": "owner"}), json!({"role": "king"}), json!({})] {
        owner
            .put(&share, &bad)
            .await
            .expect(StatusCode::BAD_REQUEST);
    }

    use StatusCode as S;
    let mut own: Option<BoxItem> = None;
    // Up through the roles, then back down: a role taken away counts at once.
    for role in [
        BoxRole::Viewer,
        BoxRole::Contributor,
        BoxRole::Editor,
        BoxRole::Contributor,
        BoxRole::Viewer,
    ] {
        owner
            .put(&share, &json!({ "role": role }))
            .await
            .expect(S::NO_CONTENT);
        let ok = |allowed: bool, yes: S| if allowed { yes } else { S::FORBIDDEN };
        let (add, edit) = (role != BoxRole::Viewer, role == BoxRole::Editor);

        let seen: BoxDetail = friend.get(&url).await.expect(S::OK).json();
        assert_eq!(seen.memory_box.role, role);
        let list: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(S::OK).json();
        assert_eq!(list[0].role, role);
        let detail: BoxDetail = owner.get(&url).await.expect(S::OK).json();
        assert_eq!(detail.shared_with.len(), 1);
        assert_eq!(detail.shared_with[0].role, role);

        let r = friend.post(&items, &note).await.expect(ok(add, S::CREATED));
        if add {
            own = Some(r.json());
        }
        let theirs = format!("{items}/{}", theirs.id);
        friend
            .put(&format!("{theirs}/transform"), &spot)
            .await
            .expect(ok(add, S::OK));
        if let Some(own) = &own {
            friend
                .patch(&format!("{items}/{}", own.id), &json!({"body": "mine"}))
                .await
                .expect(ok(add, S::OK));
        }
        friend
            .patch(&theirs, &json!({"body": "edited"}))
            .await
            .expect(ok(edit, S::OK));
        friend
            .patch(&url, &json!({"name": "Renamed"}))
            .await
            .expect(ok(edit, S::OK));
        // Never theirs to do.
        friend.empty("DELETE", &url).await.expect(S::FORBIDDEN);
        friend
            .put(&share, &json!({"role": "editor"}))
            .await
            .expect(S::FORBIDDEN);
        friend
            .empty("DELETE", &format!("{url}/shares/{}", owner_me.id))
            .await
            .expect(S::FORBIDDEN);
        // Their own table is theirs, whatever the role.
        friend
            .put(
                &format!("{url}/placement"),
                &json!({"x": 1.0, "z": 1.0, "rotation": 0.0}),
            )
            .await
            .expect(S::NO_CONTENT);
    }
    let own = format!("{items}/{}", own.unwrap().id);
    friend.empty("DELETE", &own).await.expect(S::FORBIDDEN);
    let theirs = format!("{items}/{}", theirs.id);
    friend.empty("DELETE", &theirs).await.expect(S::FORBIDDEN);
    owner
        .put(&share, &json!({"role": "editor"}))
        .await
        .expect(S::NO_CONTENT);
    friend.empty("DELETE", &theirs).await.expect(S::NO_CONTENT);
    // A viewer can still take it off their own table.
    owner
        .put(&share, &json!({"role": "viewer"}))
        .await
        .expect(S::NO_CONTENT);
    friend.empty("DELETE", &share).await.expect(S::NO_CONTENT);
}

#[tokio::test]
async fn edits_at_the_same_time_do_not_overwrite_each_other() {
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, _) = Client::register(&api, &p, "olivia").await;
    let (mut friend, friend_me) = Client::register(&api, &p, "fred").await;
    connect(&mut owner, &mut friend, &format!("{p} fred")).await;
    let b = owner.create_box("Shared").await;
    let url = format!("/api/boxes/{}", b.id);
    owner
        .put(
            &format!("{url}/shares/{}", friend_me.id),
            &json!({"role": "editor"}),
        )
        .await
        .expect(StatusCode::NO_CONTENT);
    let start: BoxItem = owner
        .post(
            &format!("{url}/items"),
            &json!({"kind": "note", "title": "n", "body": "start"}),
        )
        .await
        .expect(StatusCode::CREATED)
        .json();
    let item = format!("{url}/items/{}", start.id);
    let edit =
        |body: &str, base: &BoxItem| json!({"body": body, "base_updated_at": base.updated_at});

    // Moving it is not an edit.
    owner
        .put(
            &format!("{item}/transform"),
            &json!({"x": 0.1, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 1}),
        )
        .await
        .expect(StatusCode::OK);
    // Both start from the same text; the second one is told instead of winning.
    let first: BoxItem = friend
        .patch(&item, &edit("fred's", &start))
        .await
        .expect(StatusCode::OK)
        .json();
    let r = owner
        .patch(&item, &edit("olivia's", &start))
        .await
        .expect(StatusCode::CONFLICT);
    assert_eq!(r.error().code, ErrorCode::Conflict);
    let now: BoxDetail = owner.get(&url).await.expect(StatusCode::OK).json();
    assert!(matches!(&now.items[0].content, ItemContent::Note { body, .. } if body == "fred's"));
    owner
        .patch(&item, &edit("both", &first))
        .await
        .expect(StatusCode::OK);

    // Different things about the box, each sent alone, both stay.
    owner
        .patch(&url, &json!({"name": "New name"}))
        .await
        .expect(StatusCode::OK);
    let both: MemoryBox = friend
        .patch(&url, &json!({"style": "chest"}))
        .await
        .expect(StatusCode::OK)
        .json();
    assert_eq!(
        (both.name.as_str(), both.style),
        ("New name", BoxStyle::Chest)
    );
}

/// An owner and a friend, connected, and a box shared with the friend as `role`.
async fn shared_box<'a>(api: &'a Api, role: &str) -> (Client<'a>, Me, Client<'a>, Me, MemoryBox) {
    let p = prefix();
    let (mut owner, owner_me) = Client::register(api, &p, "olivia").await;
    let (mut friend, friend_me) = Client::register(api, &p, "fred").await;
    connect(&mut owner, &mut friend, &format!("{p} fred")).await;
    let b = owner.create_box("Shared").await;
    owner
        .put(
            &format!("/api/boxes/{}/shares/{}", b.id, friend_me.id),
            &json!({ "role": role }),
        )
        .await
        .expect(StatusCode::NO_CONTENT);
    (owner, owner_me, friend, friend_me, b)
}

async fn note(c: &mut Client<'_>, b: &MemoryBox, title: &str) -> BoxItem {
    c.post(
        &format!("/api/boxes/{}/items", b.id),
        &json!({"kind": "note", "title": title, "body": ""}),
    )
    .await
    .expect(StatusCode::CREATED)
    .json()
}

#[tokio::test]
async fn hearts_and_comments() {
    use StatusCode as S;
    let api = setup_or_skip!();
    let (mut owner, owner_me, mut friend, friend_me, b) = shared_box(&api, "viewer").await;
    let n = note(&mut owner, &b, "n").await;
    assert!(n.hearts.is_empty() && n.comments.is_empty());
    let url = format!("/api/boxes/{}/items/{}", b.id, n.id);
    let (heart, comments) = (format!("{url}/heart"), format!("{url}/comments"));

    // Even whoever may only look can give a heart, once; but not comment.
    friend.empty("PUT", &heart).await.expect(S::OK);
    let i: BoxItem = friend.empty("PUT", &heart).await.expect(S::OK).json();
    assert_eq!(
        i.hearts.iter().map(|u| u.id).collect::<Vec<_>>(),
        [friend_me.id]
    );
    assert_eq!(i.updated_at, n.updated_at, "not an edit");
    let hi = json!({"body": " Hi "});
    friend.post(&comments, &hi).await.expect(S::FORBIDDEN);

    let share = format!("/api/boxes/{}/shares/{}", b.id, friend_me.id);
    owner
        .put(&share, &json!({"role": "contributor"}))
        .await
        .expect(S::NO_CONTENT);
    friend
        .post(&comments, &json!({"body": "  "}))
        .await
        .expect(S::BAD_REQUEST);
    friend
        .post(&comments, &json!({"body": "x".repeat(501)}))
        .await
        .expect(S::BAD_REQUEST);
    friend.post(&comments, &hi).await.expect(S::OK);
    let i: BoxItem = owner
        .post(&comments, &json!({"body": "Hello"}))
        .await
        .expect(S::OK)
        .json();
    let said: Vec<_> = i
        .comments
        .iter()
        .map(|c| (c.author.id, c.body.as_str()))
        .collect();
    assert_eq!(said, [(friend_me.id, "Hi"), (owner_me.id, "Hello")]);
    // They come with the box, too.
    let d: BoxDetail = friend
        .get(&format!("/api/boxes/{}", b.id))
        .await
        .expect(S::OK)
        .json();
    assert_eq!(d.items, vec![i.clone()]);

    // One's own comment, or anybody's for the owner.
    let (hi, hello) = (i.comments[0].id, i.comments[1].id);
    friend
        .empty("DELETE", &format!("{comments}/{hello}"))
        .await
        .expect(S::FORBIDDEN);
    owner
        .empty("DELETE", &format!("{comments}/{hi}"))
        .await
        .expect(S::OK);
    let i: BoxItem = friend.empty("DELETE", &heart).await.expect(S::OK).json();
    assert!(i.hearts.is_empty());
    assert_eq!(i.comments.len(), 1);

    // Strangers see nothing.
    let (mut eve, _) = Client::register(&api, &prefix(), "eve").await;
    eve.empty("PUT", &heart).await.expect(S::NOT_FOUND);
    eve.post(&comments, &json!({"body": "x"}))
        .await
        .expect(S::NOT_FOUND);
}

#[tokio::test]
async fn a_box_is_shared_with_ten_people_at_most() {
    use StatusCode as S;
    let api = setup_or_skip!();
    let p = prefix();
    let (mut owner, _) = Client::register(&api, &p, "owner").await;
    let b = owner.create_box("full").await;
    let mut ids = Vec::new();
    for i in 0..=limits::BOX_PEOPLE_MAX {
        let name = format!("f{i}");
        let (mut friend, me) = Client::register(&api, &p, &name).await;
        connect(&mut owner, &mut friend, &me.find_name).await;
        ids.push(me.id);
    }
    let url = |id: &Uuid| format!("/api/boxes/{}/shares/{id}", b.id);
    let role = json!({"role": "viewer"});
    let (last, first) = ids.split_last().unwrap();
    for id in first {
        owner.put(&url(id), &role).await.expect(S::NO_CONTENT);
    }
    let r = owner.put(&url(last), &role).await.expect(S::CONFLICT);
    assert!(r.error().message.contains("at most 10"));
    // Those who have it can still be given another role, and a place that is freed taken.
    let editor = json!({"role": "editor"});
    owner
        .put(&url(&first[0]), &editor)
        .await
        .expect(S::NO_CONTENT);
    owner
        .empty("DELETE", &url(&first[0]))
        .await
        .expect(S::NO_CONTENT);
    owner.put(&url(last), &role).await.expect(S::NO_CONTENT);
}

#[tokio::test]
async fn deleted_things_can_be_put_back() {
    use StatusCode as S;
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let (mut owner, _, mut friend, _, b) = shared_box(&api, "contributor").await;
    let url = format!("/api/boxes/{}", b.id);
    let (a, f) = (
        note(&mut owner, &b, "a").await,
        note(&mut friend, &b, "f").await,
    );
    for i in [&a, &f] {
        let item = format!("{url}/items/{}", i.id);
        owner.empty("DELETE", &item).await.expect(S::NO_CONTENT);
        // Gone for everything but the trash.
        owner.empty("DELETE", &item).await.expect(S::NOT_FOUND);
        owner
            .patch(&item, &json!({"body": "x"}))
            .await
            .expect(S::NOT_FOUND);
        owner
            .put(
                &format!("{item}/transform"),
                &json!({"x": 0.1, "y": 0.0, "rotation": 0.0, "scale": 1.0, "layer": 1}),
            )
            .await
            .expect(S::NOT_FOUND);
    }
    let d: BoxDetail = owner.get(&url).await.expect(S::OK).json();
    assert!(d.items.is_empty());
    assert_eq!(d.memory_box.item_count, 0);

    let trash = format!("{url}/trash");
    let ids = |r: Resp| -> Vec<Uuid> {
        r.json::<Vec<TrashedItem>>()
            .iter()
            .map(|t| t.item.id)
            .collect()
    };
    assert_eq!(ids(owner.get(&trash).await), [f.id, a.id]);
    // Only their own for a contributor.
    assert_eq!(ids(friend.get(&trash).await), [f.id]);
    friend
        .empty("POST", &format!("{url}/items/{}/restore", a.id))
        .await
        .expect(S::FORBIDDEN);
    let back: BoxItem = friend
        .empty("POST", &format!("{url}/items/{}/restore", f.id))
        .await
        .expect(S::OK)
        .json();
    assert_eq!(back, f);

    // One list over all boxes says the same, and where each belongs.
    let all = |r: Resp| -> Vec<(Uuid, Uuid)> {
        r.expect(S::OK)
            .json::<Vec<TrashedFrom>>()
            .iter()
            .map(|t| (t.box_id, t.gone.item.id))
            .collect()
    };
    assert_eq!(all(owner.get("/api/trash/items").await), [(b.id, a.id)]);
    assert!(all(friend.get("/api/trash/items").await).is_empty());

    // The whole box: off both tables, and back with its contents and shares.
    friend
        .empty("POST", &format!("{url}/restore"))
        .await
        .expect(S::NOT_FOUND);
    owner.empty("DELETE", &url).await.expect(S::NO_CONTENT);
    for c in [&mut owner, &mut friend] {
        c.get(&url).await.expect(S::NOT_FOUND);
        let list: Vec<MemoryBox> = c.get("/api/boxes").await.expect(S::OK).json();
        assert!(list.is_empty());
    }
    let t: Vec<TrashedBox> = owner.get("/api/trash").await.expect(S::OK).json();
    assert_eq!((t.len(), t[0].id, t[0].item_count), (1, b.id, 1));
    let t: Vec<TrashedBox> = friend.get("/api/trash").await.expect(S::OK).json();
    assert!(t.is_empty());
    friend
        .empty("POST", &format!("{url}/restore"))
        .await
        .expect(S::NOT_FOUND);
    owner
        .empty("POST", &format!("{url}/restore"))
        .await
        .expect(S::OK);
    let d: BoxDetail = friend.get(&url).await.expect(S::OK).json();
    assert_eq!(d.items, vec![f.clone()]);

    // After a month it is gone for good; what is newer stays.
    let age = async |days: i32| {
        sqlx::query(
            "UPDATE box_items SET deleted_at = now() - make_interval(days => $2) WHERE id = $1",
        )
        .bind(a.id)
        .bind(days)
        .execute(&state.db)
        .await
        .unwrap();
        empty_trash(&state).await.unwrap();
    };
    age(29).await;
    assert_eq!(ids(owner.get(&trash).await), [a.id]);
    age(31).await;
    assert!(ids(owner.get(&trash).await).is_empty());
}

#[tokio::test]
async fn who_has_a_box_open() {
    use StatusCode as S;
    let api = setup_or_skip!();
    let (mut owner, _, mut friend, friend_me, b) = shared_box(&api, "viewer").await;
    let private = owner.create_box("Private").await;
    // No event socket, no presence.
    friend
        .put("/api/presence", &json!({ "box_id": b.id }))
        .await
        .expect(S::BAD_REQUEST);

    let mut socks = Vec::new();
    for c in [&mut owner, &mut friend] {
        let t: EventTicket = c
            .empty("POST", "/api/events/ticket")
            .await
            .expect(S::OK)
            .json();
        let mut ws = warp::test::ws()
            .path(&format!("/api/events/socket?ticket={}", t.ticket))
            .handshake(api.clone())
            .await
            .expect("socket");
        let ServerEvent::Hello { client_id } = next_event(&mut ws).await else {
            panic!("no hello");
        };
        socks.push((ws, client_id.to_string()));
    }
    let (mut friend_ws, friend_tab) = socks.pop().unwrap();
    let (mut owner_ws, _) = socks.pop().unwrap();
    let open = |c: &Client<'_>, tab: &str, id: Uuid| {
        c.req("PUT", "/api/presence")
            .header(CLIENT_ID_HEADER, tab)
            .json(&json!({ "box_id": id }))
    };

    let r = open(&friend, &friend_tab, private.id);
    friend.send(r).await.expect(S::NOT_FOUND);
    // Somebody else's tab.
    let r = open(&owner, &friend_tab, b.id);
    owner.send(r).await.expect(S::BAD_REQUEST);

    let r = open(&friend, &friend_tab, b.id);
    let here: Vec<BoxPresence> = friend.send(r).await.expect(S::OK).json();
    let version = here[0].version;
    let fred = BoxPresence {
        box_id: b.id,
        version,
        users: vec![PublicUser {
            id: friend_me.id,
            display_name: "fred".into(),
        }],
    };
    assert_eq!(here, vec![fred.clone()]);
    let seen = next_event(&mut owner_ws).await;
    assert_eq!(seen, ServerEvent::Presence(fred.clone()));
    assert_eq!(next_event(&mut friend_ws).await, seen);

    // Closing the tab takes them out.
    drop(friend_ws);
    let ServerEvent::Presence(gone) = next_event(&mut owner_ws).await else {
        panic!("no presence");
    };
    assert_eq!((gone.box_id, gone.users.len()), (b.id, 0));
    assert!(gone.version > version);
}

/// Lets the moment something was sealed until pass.
async fn time_passes(state: &AppState, table: &str, id: Uuid) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET sealed_until = now() - interval '1 second' WHERE id = $1"
    )))
    .bind(id)
    .execute(&state.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_time_capsule_opens_once_and_only_when_it_is_time() {
    use StatusCode as S;
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let (mut owner, _, mut friend, _, b) = shared_box(&api, "editor").await;
    let url = format!("/api/boxes/{}", b.id);
    let n = note(&mut owner, &b, "inside").await;
    let item = format!("{url}/items/{}", n.id);
    let img: ImageInfo = owner
        .upload("a.png", TINY_PNG)
        .await
        .expect(S::CREATED)
        .json();
    owner
        .post(
            &format!("{url}/items"),
            &json!({"kind": "image", "image_id": img.id}),
        )
        .await
        .expect(S::CREATED);
    friend.get(&img.url).await.expect(S::OK);
    let at =
        |secs: i64| json!({ "opens_at": chrono::Utc::now() + chrono::TimeDelta::seconds(secs) });
    let (seal, open) = (format!("{url}/seal"), format!("{url}/open"));

    friend.post(&seal, &at(3600)).await.expect(S::FORBIDDEN);
    owner.post(&seal, &at(-5)).await.expect(S::BAD_REQUEST);
    owner
        .post(&seal, &at(200 * 366 * 86400))
        .await
        .expect(S::BAD_REQUEST);
    let sealed: MemoryBox = owner.post(&seal, &at(3600)).await.expect(S::OK).json();
    assert!(sealed.is_sealed());
    // No second thoughts.
    owner.post(&seal, &at(60)).await.expect(S::CONFLICT);

    // Shut for everybody, its owner included.
    for c in [&mut owner, &mut friend] {
        let d: BoxDetail = c.get(&url).await.expect(S::OK).json();
        assert!(d.items.is_empty() && d.memory_box.is_sealed());
        assert_eq!(d.memory_box.item_count, 2);
        c.empty("POST", &open).await.expect(S::FORBIDDEN);
        c.patch(&item, &json!({"body": "x"}))
            .await
            .expect(S::CONFLICT);
        c.empty("DELETE", &item).await.expect(S::CONFLICT);
        c.empty("PUT", &format!("{item}/heart"))
            .await
            .expect(S::CONFLICT);
        c.get(&format!("{url}/trash")).await.expect(S::CONFLICT);
        let all: Vec<TrashedFrom> = c.get("/api/trash/items").await.expect(S::OK).json();
        assert!(all.is_empty());
        c.post(
            &format!("{url}/items"),
            &json!({"kind": "note", "title": "late", "body": ""}),
        )
        .await
        .expect(S::CONFLICT);
    }
    friend.get(&img.url).await.expect(S::NOT_FOUND);

    // Deleting and putting it back doesn't open it.
    owner.empty("DELETE", &url).await.expect(S::NO_CONTENT);
    let back: MemoryBox = owner
        .empty("POST", &format!("{url}/restore"))
        .await
        .expect(S::OK)
        .json();
    assert!(back.is_sealed());

    time_passes(&state, "memory_boxes", b.id).await;
    // Time alone doesn't open it: somebody has to.
    let d: BoxDetail = friend.get(&url).await.expect(S::OK).json();
    assert!(d.items.is_empty());
    let opened: MemoryBox = friend.empty("POST", &open).await.expect(S::OK).json();
    assert!(!opened.is_sealed());
    let d: BoxDetail = owner.get(&url).await.expect(S::OK).json();
    assert_eq!(d.items.len(), 2);
    friend.get(&img.url).await.expect(S::OK);
    owner
        .patch(&item, &json!({"body": "x"}))
        .await
        .expect(S::OK);
    // Opened for good; opening it again changes nothing.
    owner.post(&seal, &at(3600)).await.expect(S::CONFLICT);
    let again: MemoryBox = owner.empty("POST", &open).await.expect(S::OK).json();
    assert_eq!(again.seal, opened.seal);
}

#[tokio::test]
async fn a_sealed_letter_keeps_its_secret() {
    use StatusCode as S;
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let (mut owner, _, mut friend, _, b) = shared_box(&api, "contributor").await;
    let url = format!("/api/boxes/{}", b.id);
    let letter = |secs: i64| {
        json!({"kind": "note", "title": "For you", "body": "secret",
               "opens_at": chrono::Utc::now() + chrono::TimeDelta::seconds(secs)})
    };
    owner
        .post(&format!("{url}/items"), &letter(-5))
        .await
        .expect(S::BAD_REQUEST);
    let r = owner
        .post(&format!("{url}/items"), &letter(3600))
        .await
        .expect(S::CREATED);
    assert!(!String::from_utf8_lossy(&r.body).contains("secret"));
    let i: BoxItem = r.json();
    let item = format!("{url}/items/{}", i.id);
    for c in [&mut owner, &mut friend] {
        let r = c.get(&url).await.expect(S::OK);
        let text = String::from_utf8_lossy(&r.body).into_owned();
        assert!(text.contains("For you") && !text.contains("secret"));
        c.empty("POST", &format!("{item}/open"))
            .await
            .expect(S::FORBIDDEN);
    }
    owner
        .patch(&item, &json!({"body": "changed"}))
        .await
        .expect(S::CONFLICT);
    // The outside is still like any other item.
    let r = friend
        .empty("PUT", &format!("{item}/heart"))
        .await
        .expect(S::OK);
    assert!(!String::from_utf8_lossy(&r.body).contains("secret"));
    // In the bin, too.
    owner.empty("DELETE", &item).await.expect(S::NO_CONTENT);
    let r = owner.get(&format!("{url}/trash")).await.expect(S::OK);
    assert!(!String::from_utf8_lossy(&r.body).contains("secret"));
    owner
        .empty("POST", &format!("{item}/restore"))
        .await
        .expect(S::OK);

    time_passes(&state, "box_items", i.id).await;
    let opened: BoxItem = friend
        .empty("POST", &format!("{item}/open"))
        .await
        .expect(S::OK)
        .json();
    assert!(matches!(&opened.content, ItemContent::Note { body, .. } if body == "secret"));
    owner
        .patch(&item, &json!({"body": "changed"}))
        .await
        .expect(S::OK);
}

#[tokio::test]
async fn places_on_the_map() {
    use StatusCode as S;
    let api = setup_or_skip!();
    let (mut owner, _, mut friend, _, b) = shared_box(&api, "viewer").await;
    let items = format!("/api/boxes/{}/items", b.id);
    let place =
        |lat: f64, lon: f64| json!({"kind": "place", "name": " Marmaris ", "lat": lat, "lon": lon});
    for (lat, lon) in [(91.0, 0.0), (0.0, -181.0)] {
        owner
            .post(&items, &place(lat, lon))
            .await
            .expect(S::BAD_REQUEST);
    }
    friend
        .post(&items, &place(36.85, 28.27))
        .await
        .expect(S::FORBIDDEN);
    let i: BoxItem = owner
        .post(&items, &place(36.85, 28.27))
        .await
        .expect(S::CREATED)
        .json();
    let marmaris = ItemContent::Place {
        name: "Marmaris".into(),
        lat: 36.85,
        lon: 28.27,
    };
    assert_eq!(i.content, marmaris);
    let i: BoxItem = owner
        .patch(&format!("{items}/{}", i.id), &json!({"title": "Beach"}))
        .await
        .expect(S::OK)
        .json();
    assert!(matches!(i.content, ItemContent::Place { ref name, .. } if name == "Beach"));
}

#[tokio::test]
async fn photos_have_a_limit_per_user_and_deleting_for_good_frees_it() {
    use StatusCode as S;
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let (mut owner, owner_me, mut friend, _, b) = shared_box(&api, "contributor").await;
    let url = format!("/api/boxes/{}", b.id);
    let size = TINY_PNG.len() as u64;
    let used = async |c: &mut Client<'_>| -> u64 {
        let u: ImageUsage = c.get("/api/images/usage").await.expect(S::OK).json();
        assert_eq!(u.limit, MAX_USER_IMAGE_BYTES);
        u.used
    };
    assert_eq!(used(&mut owner).await, 0);
    let add = async |c: &mut Client<'_>| -> (ImageInfo, BoxItem) {
        let img: ImageInfo = c.upload("a.png", TINY_PNG).await.expect(S::CREATED).json();
        let item = c
            .post(
                &format!("{url}/items"),
                &json!({"kind": "image", "image_id": img.id}),
            )
            .await
            .expect(S::CREATED)
            .json();
        (img, item)
    };
    let (img, item) = add(&mut owner).await;
    // As if it had filled the space but for one more of these.
    let fill = async |bytes: u64| {
        sqlx::query("UPDATE images SET size_bytes = $2 WHERE id = $1")
            .bind(img.id)
            .bind(bytes as i64)
            .execute(&state.db)
            .await
            .unwrap();
    };
    fill(MAX_USER_IMAGE_BYTES - size).await;
    // Two at once: only one still fits.
    let mut again = Client {
        api: &api,
        cookie: owner.cookie.clone(),
        csrf: true,
    };
    let (x, y) = tokio::join!(
        owner.upload("b.png", TINY_PNG),
        again.upload("c.png", TINY_PNG)
    );
    let mut got = [x.status, y.status];
    got.sort();
    assert_eq!(got, [S::CREATED, S::FORBIDDEN]);
    assert_eq!(used(&mut owner).await, MAX_USER_IMAGE_BYTES);
    // Everybody has their own.
    let (theirs, their_item) = add(&mut friend).await;
    assert_eq!(used(&mut friend).await, size);

    // Deleted it still counts, until it is deleted for good.
    let gone = format!("{url}/trash/{}", item.id);
    owner.empty("DELETE", &gone).await.expect(S::NOT_FOUND);
    owner
        .empty("DELETE", &format!("{url}/items/{}", item.id))
        .await
        .expect(S::NO_CONTENT);
    assert_eq!(used(&mut owner).await, MAX_USER_IMAGE_BYTES);
    friend.empty("DELETE", &gone).await.expect(S::FORBIDDEN);
    owner.empty("DELETE", &gone).await.expect(S::NO_CONTENT);
    assert_eq!(used(&mut owner).await, size);
    owner.get(&img.url).await.expect(S::NOT_FOUND);
    owner
        .empty("POST", &format!("{url}/items/{}/restore", item.id))
        .await
        .expect(S::NOT_FOUND);

    // A whole box, with what friends put in it.
    let trash = format!("/api/trash/{}", b.id);
    owner.empty("DELETE", &trash).await.expect(S::NOT_FOUND);
    owner.empty("DELETE", &url).await.expect(S::NO_CONTENT);
    friend.empty("DELETE", &trash).await.expect(S::NOT_FOUND);
    owner.empty("DELETE", &trash).await.expect(S::NO_CONTENT);
    assert_eq!(used(&mut friend).await, 0);
    friend.get(&theirs.url).await.expect(S::NOT_FOUND);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM box_items WHERE id = $1")
        .bind(their_item.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_ne!(owner_me.id, their_item.author.id);
}

#[tokio::test]
async fn passwords_sessions_and_deleting_the_account() {
    use StatusCode as S;
    let Some(state) = setup_state().await else {
        return;
    };
    let api = api(state.clone());
    let (mut owner, owner_me, mut friend, friend_me, b) = shared_box(&api, "contributor").await;
    let login = async |password: &str| {
        let mut c = Client::anon(&api);
        let r = c
            .post(
                "/api/auth/login",
                &json!({"username": owner_me.username, "password": password}),
            )
            .await;
        (c, r.status)
    };
    let (mut other, status) = login("correct horse").await;
    assert_eq!(status, S::OK);

    let change = |current: &str, new: &str| json!({"current": current, "new": new});
    owner
        .post("/api/me/password", &change("wrong", "battery staple"))
        .await
        .expect(S::FORBIDDEN);
    owner
        .post("/api/me/password", &change("correct horse", "short"))
        .await
        .expect(S::BAD_REQUEST);
    other.get("/api/me").await.expect(S::OK);
    owner
        .post(
            "/api/me/password",
            &change("correct horse", "battery staple"),
        )
        .await
        .expect(S::NO_CONTENT);
    // Signed out everywhere else, not here.
    other.get("/api/me").await.expect(S::UNAUTHORIZED);
    owner.get("/api/me").await.expect(S::OK);
    assert_eq!(login("correct horse").await.1, S::UNAUTHORIZED);

    let (mut other, _) = login("battery staple").await;
    owner
        .empty("DELETE", "/api/me/sessions")
        .await
        .expect(S::NO_CONTENT);
    other.get("/api/me").await.expect(S::UNAUTHORIZED);
    owner.get("/api/me").await.expect(S::OK);

    // By whoever runs the server.
    let new = storykeep_server::account::reset_password(&state.db, &owner_me.username)
        .await
        .unwrap();
    owner.get("/api/me").await.expect(S::UNAUTHORIZED);
    let (mut owner, status) = login(&new).await;
    assert_eq!(status, S::OK);

    // Photos of each in the other's box, then one of them leaves.
    let theirs = friend.create_box("Fred's").await;
    friend
        .put(
            &format!("/api/boxes/{}/shares/{}", theirs.id, owner_me.id),
            &json!({"role": "contributor"}),
        )
        .await
        .expect(S::NO_CONTENT);
    let mut photos = Vec::new();
    for (owners, id) in [(true, theirs.id), (false, b.id), (false, theirs.id)] {
        let c = if owners { &mut owner } else { &mut friend };
        let img: ImageInfo = c.upload("a.png", TINY_PNG).await.expect(S::CREATED).json();
        c.post(
            &format!("/api/boxes/{id}/items"),
            &json!({"kind": "image", "image_id": img.id}),
        )
        .await
        .expect(S::CREATED);
        photos.push(img);
    }
    assert_eq!(
        &friend.get(&photos[2].url).await.expect(S::OK).body[..],
        TINY_PNG
    );
    let del = |password: &str| json!({ "password": password });
    let r = owner.req("DELETE", "/api/me").json(&del("wrong"));
    owner.send(r).await.expect(S::FORBIDDEN);
    let r = owner.req("DELETE", "/api/me").json(&del(&new));
    owner.send(r).await.expect(S::NO_CONTENT);
    assert_eq!(login(&new).await.1, S::UNAUTHORIZED);
    let left: Vec<MemoryBox> = friend.get("/api/boxes").await.expect(S::OK).json();
    assert_eq!(left.iter().map(|b| b.id).collect::<Vec<_>>(), [theirs.id]);
    assert_eq!(left[0].item_count, 1);
    friend.get(&photos[0].url).await.expect(S::NOT_FOUND);
    friend.get(&photos[2].url).await.expect(S::OK);
    let conns: Vec<Connection> = friend.get("/api/connections").await.expect(S::OK).json();
    assert!(conns.is_empty());
    assert!(
        state
            .storage
            .get(&format!("images/{}", photos[0].id))
            .await
            .is_err()
    );
    assert_ne!(friend_me.id, owner_me.id);
}
