# Storykeep

3D "memory boxes" app. Users register/log in, find each other by a preshared `find_name`,
connect, and create customizable 3D metal boxes (style, color, metallic/roughness, …) holding notes
and images. Boxes can be shared with connections, each with a role (`BoxRole`: viewer,
contributor, editor; table in `docs/api.md`). **Ask `BoxRole::can_add` / `can_edit` /
`can_edit_item`**, on the server and in the client, rather than comparing roles.

## Layout

- `crates/shared` – API contract (serde types). wasm-safe. **Change it deliberately**: both
  server and client depend on it. Route table: `docs/api.md`.
- `crates/server` – warp + sqlx (Postgres) + S3 (SeaweedFS) backend. Binary `storykeep-server`.
- `crates/client` – Bevy app, **browser only** (wasm32-unknown-unknown, built with trunk).
  Box models are assets: `crates/client/assets/models/<style>.glb`, one per `BoxStyle`
  (node layout `Box > Base, Hinge > Lid`, materials `Body`/`Lining`/`Trim`; their size
  must match `BoxStyle::dims` and the wall footprints in `surfaces.rs`).
  The tablecloth is `crates/client/assets/textures/tablecloth.svg` (one seamless tile, drawn
  by the browser for the 3D table and used as is by the loading screen in `index.html`).
- Client UI: no sidebars. Every panel is a paper card floating in the 3D scene
  (`crates/client/src/panels.rs`: one egui context per `PanelKind`, rendered to a texture
  on a quad in the scene itself: depth-tested, so a box or its lid can hide it, except the
  login and friends cards, drawn over the scene by the screen-UI camera, `PanelKind::on_top`; cards are
  lifted to stay above the table; the box and item cards keep their size and place on screen as you zoom and slide out of the box's way,
  `editor::CardsBeside`). No card scrolls as a whole: each grows to fit, and only a long part of it
  scrolls (the box card's Customize tab, a long note on the item card, the friends card's lists of people), via `panels::scroll_area`, which keeps the wheel while it can scroll. Only the
  logo/menu, toasts and box name tags are screen-space. Bare paper on a card passes clicks and drags on to
  the camera; only widgets take the pointer (`UiPointer`). The wheel (or a pinch) over a card zooms
  the card, up to what fits on screen (`Panels::zoom_by`). Keep cards quiet: one form at a time
  (`items::Form`), what is seldom needed behind the three dots (`ui::more_menu`), no zoom percentages or
  long hints. The menu and the friends card push the item card aside (`UiToggles::cover_left`); a click
  outside the menu only shuts it. Camera: left drag pans, right
  drag orbits (yaw + tilt), wheel zooms. Look: `docs/artstyle.jpeg`.
- One box stands on the table at a time (`Room::on_table`, remembered in the browser); the others
  are chosen from the menu or with the arrows below. A shared box is the same box
  for everyone. A box being moved is lifted, leans and drops (`boxes::Swing`). Each user arranges their own table: dragging a box moves it, its brass corner
  knob turns it, saved per user as `BoxPlacement`. Items have an `ItemTransform` any box
  member but a viewer may change (the item picked up gets its own card, `PanelKind::Item`, left of the
  box); its `surface` puts them on the floor, a wall, or the lid (inside or
  on top; lid-top items come with every box as `MemoryBox::on_lid` and always show; the lid
  shuts while the item in hand is on top, see `contents::LidDown`); face
  geometry lives in `crates/client/src/surfaces.rs`.
- Live updates: the server pushes `ServerEvent`s over a WebSocket (`crates/server/src/events.rs`,
  `routes/events.rs`; client `live.rs`, applied where the data lives). **A handler that changes
  something others see must publish it** (`state.events.publish(users, &event, sess.client)`,
  `sess.client` so the change isn't echoed back to the tab that made it). See `docs/api.md`.
- A box is shared with at most `limits::BOX_PEOPLE_MAX` people. Names go through `validate::one_way`.
- Deleting is soft (`deleted_at`, 30 days; the menu lists it all, `GET /api/trash` and `/api/trash/items`): new queries on `memory_boxes` / `box_items` must
  skip deleted rows.
- Time capsules (boxes) and sealed letters (notes) share `Seal`: anything that returns or changes
  a box's items must go through `boxes::role_inside`, and nothing may leak a sealed body.
- Places (`ItemContent::Place`): maps are OpenStreetMap tiles and Nominatim searches fetched by
  the browser (`map.rs`; keep the attribution, and keep searches to a button press).
- `Utc::now` panics in the browser: use `web::now`.
- Logging in and "My account" are real HTML forms in `index.html` (password managers, phone
  keyboards, screen readers), worked by `auth.rs` / `account.rs` through `web::FormEvents`; so are the loading and
  error screens. The page's inline scripts are allowed by hash (`headers.rs`): no `eval`, no other hosts
  than those in its `MAPS`.
- Requests give up after a while (`web::give_up_after`); what is being written is kept in the browser
  (`drafts.rs`); lists leave out items of a kind the client doesn't know (`api::known`).
- Text fields in the scene are only made with `typing::singleline` / `multiline`: on phones, touching one opens a
  real field at the top of the page (`#typing` in `index.html`, opened by the page itself while it handles the
  touch, or no keyboard would come), and its text goes into the egui one. A finger has no move before its press,
  so `panels::aim_touches` finds the card under it before egui hears of the touch; less than
  `panels::TOUCH_SLOP` of movement is a tap. Try it with Chrome's touch emulation *and* a phone's user agent.
- Cards are drawn at the resolution they are seen at (`panels::density_for`). Upright phones get the box above
  and one card below (`panels::is_narrow`). Test pixel density with Chrome's `--force-device-scale-factor`: its
  device emulation leaves the canvas at 1×.
- Every text in the client goes through `lang::t` / `lang::tf` and needs a line in
  `lang::TURKISH` (`cargo test -p storykeep-client` finds missing ones).
- Surfaces (wood, tin, felt, cloth weave) are generated in `crates/client/src/textures.rs`; a box that
  is neither metallic nor lacquered is wood (`Surfaces::of`); the lining is plain velvet.
- Shaders are compiled in the browser, and on Windows that freezes the page for seconds each.
  `src/shaders/shadows.wesl` replaces Bevy's shadows with only what the scene uses (one spot
  light); keep the number of different material / mesh-attribute combinations small.
- `migrations/` – sqlx migrations, applied by the server at startup.
- `flake/` – Nix dev env (flake-parts + import-tree). `flake.nix` is generated: edit `flake/*.nix`
  and run `nix run .#write-flake` if inputs change.

## Dev workflow (inside `nix develop`)

- Services (Postgres :5433, SeaweedFS S3 :8333): `backend-services` (TUI) or
  `backend-services up -t=false` (headless). Data goes in `./data/`.
- Env vars come from the dev shell: `DATABASE_URL`, `S3_ENDPOINT`, `S3_REGION`, `S3_ACCESS_KEY`,
  `S3_SECRET_KEY`, `S3_BUCKET`. Server also reads `BIND_ADDR` (default `127.0.0.1:3030`),
  `STATIC_DIR` (default: the embedded client with `--features bundle`, else `dist`),
  `COOKIE_SECURE` (default: true unless `BIND_ADDR` is a loopback address), `TRUST_PROXY`
  (default false; rate limits then count the last `X-Forwarded-For` address),
  `DATABASE_MAX_CONNECTIONS` (default 16).
- Server: `cargo run -p storykeep-server`
- Client: `cd crates/client && trunk serve` → http://127.0.0.1:8000 (proxies `/api` to :3030).
- sqlx: queries use the compile-time macros; after changing SQL run
  `cargo sqlx prepare --workspace` with the DB up and commit `.sqlx/`. Builds without a DB use
  `SQLX_OFFLINE=true` (needed for `cargo check --workspace` when Postgres is down).
- Deploy: `render.yaml` (Render + Supabase) or `compose.yaml` (own machine). Run one server only: live
  updates and rate limits are kept in its memory. A forgotten password:
  `storykeep-server reset-password <username>` with `DATABASE_URL` set.
- Release builds of the client leave `.br` and `.gz` copies next to the large files (`Trunk.toml`; Brotli needs
  the `brotli` tool). The server sends those from `STATIC_DIR` too, and has hashed files cached for good.
- Release: `build-release` → `target/release/storykeep-server`, one binary holding the
  API, migrations and the client (trunk release build of `dist/`, embedded by the server's
  `bundle` feature; `STATIC_DIR`, if set, still overrides it). Postgres and the S3 store stay
  external: run it with the env vars above (`BIND_ADDR`, `COOKIE_SECURE=true` behind HTTPS).
- Checks: `cargo clippy --workspace --all-targets`, `cargo test --workspace`
  (the API tests need the services up; `SKIP_API_TESTS=1` skips them),
  `cargo check -p storykeep-client --target wasm32-unknown-unknown`, `nix fmt`.
