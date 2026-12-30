# Storykeep HTTP API

All routes are under `/api`, take and return JSON (types in `crates/shared/src/lib.rs`),
and need a valid `sk_session` cookie unless marked *public*. Errors return `ApiError`
with the matching status code. IDs are UUIDs.

## Session cookie

`sk_session=<base64url 32 random bytes>; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000`
(+ `Secure` when `COOKIE_SECURE` is on: the default unless the server listens on localhost only). The DB stores only `sha256(token)`. Sessions slide:
`last_seen_at` / `expires_at` are bumped on use (at most once a minute). Logout deletes the row
and clears the cookie.

The client is served from the same origin as the API (trunk proxies `/api` in dev, the
server serves `dist/` in prod), so no CORS is needed. State-changing requests
(POST/PUT/PATCH/DELETE) must carry `X-Requested-With: storykeep` as CSRF protection;
the server rejects them with 403 otherwise.

## Rate limits

Too many tries get a 429 (`too_many_requests`) with `Retry-After`: login, 10 failures per
address and account and 100 tries per address in 15 minutes; registration, 30 per address an
hour; looking people up (`/api/users/find` and `POST /api/connections` together), 60 per user
a minute. Counted in the server's memory (`crates/server/src/limit.rs`).

## Routes

| Method | Path | Body | Response | Notes |
|---|---|---|---|---|
| POST | /api/auth/register | RegisterRequest | 201 Me + cookie | *public*. 409 if username or find_name taken |
| POST | /api/auth/login | LoginRequest | 200 Me + cookie | *public*. 401 on bad credentials (same message for unknown user) |
| POST | /api/auth/logout | – | 204 | clears cookie |
| GET | /api/me | – | Me | 401 if not logged in (client uses this to check the session on startup) |
| PATCH | /api/me | UpdateMeRequest | Me | |
| POST | /api/me/password | ChangePasswordRequest | 204 | 403 if `current` is wrong; ends every other session of the user |
| DELETE | /api/me/sessions | – | 204 | signs the user out everywhere else |
| DELETE | /api/me | DeleteAccountRequest | 204 | 403 if the password is wrong; deletes the account, its boxes, items (in boxes of others too) and photos for good |
| GET | /api/users/find?name=… | – | PublicUser | exact, case-insensitive find_name match; 404 otherwise |
| GET | /api/connections | – | Vec\<Connection\> | pending (both directions) + accepted |
| POST | /api/connections | ConnectRequest | 201 Connection | if the other user already has a pending request to the caller, it becomes accepted. 409 if already connected/pending. 400 on self |
| POST | /api/connections/{id}/accept | – | Connection | addressee only |
| DELETE | /api/connections/{id} | – | 204 | either side; also removes box_shares between the two users, and where they had put those boxes |
| GET | /api/boxes | – | Vec\<MemoryBox\> | owned + shared with caller (the client shows one at a time on its tabletop; there is no visiting other users). Each carries `on_lid`: its items on top of the lid, shown even while it is shut |
| POST | /api/boxes | CreateBoxRequest | 201 MemoryBox | |
| GET | /api/boxes/{id} | – | BoxDetail | owner or shared |
| PATCH | /api/boxes/{id} | UpdateBoxRequest | MemoryBox | owner or editor; send only the fields that changed, so people changing different things keep both |
| DELETE | /api/boxes/{id} | – | 204 | owner only; off everybody's table, but kept for `limits::TRASH_DAYS` so the owner can put it back |
| PUT | /api/boxes/{id}/shares/{user_id} | ShareRequest | 204 | owner only; target must be an accepted connection. Shares the box, or changes the role of someone who has it (see Roles). 409 once it is shared with `limits::BOX_PEOPLE_MAX` (10) people |
| DELETE | /api/boxes/{id}/shares/{user_id} | – | 204 | owner, or the user it is shared with when `user_id` is themselves (taking it off their own table); also forgets where that user had put the box |
| PUT | /api/boxes/{id}/placement | BoxPlacement | 204 | owner or shared: where the box stands on the *caller's* table (each user arranges their own; returned as `MemoryBox::placement`) |
| DELETE | /api/boxes/{id}/placement | – | 204 | owner or shared: back to the client's automatic layout |
| POST | /api/boxes/{id}/items | CreateItemRequest | 201 BoxItem | owner, editor or contributor |
| PATCH | /api/boxes/{id}/items/{item_id} | UpdateItemRequest | BoxItem | the author (unless a viewer now), box owner or editor. With `base_updated_at` (the version that was edited): 409 if somebody changed the item since. Moving an item doesn't count as a change |
| PUT | /api/boxes/{id}/items/{item_id}/transform | ItemTransform | BoxItem | owner, editor or contributor: moves the item; `surface` picks the floor, a wall, the underside or the top of the lid (absent = floor) |
| DELETE | /api/boxes/{id}/items/{item_id} | – | 204 | the author (unless a viewer now), box owner or editor |
| POST | /api/boxes/{id}/seal | SealRequest | MemoryBox | owner only, once ever: makes the box a time capsule (see Seals) |
| POST | /api/boxes/{id}/open | – | MemoryBox | owner, editor or contributor: opens a capsule whose time has come; 403 before |
| POST | /api/boxes/{id}/items/{item_id}/open | – | BoxItem | owner, editor or contributor: opens a sealed letter whose time has come; 403 before |
| GET | /api/boxes/{id}/trash | – | Vec\<TrashedItem\> | the deleted items of the box the caller may put back (those they may delete), last deleted first |
| POST | /api/boxes/{id}/items/{item_id}/restore | – | BoxItem | whoever may delete the item |
| PUT, DELETE | /api/boxes/{id}/items/{item_id}/heart | – | BoxItem | any member: gives the item the caller's heart / takes it back |
| POST | /api/boxes/{id}/items/{item_id}/comments | CommentRequest | BoxItem | owner, editor or contributor |
| DELETE | /api/boxes/{id}/items/{item_id}/comments/{comment_id} | – | BoxItem | the comment's author, box owner or editor |
| GET | /api/trash | – | Vec\<TrashedBox\> | the caller's own deleted boxes |
| GET | /api/trash/items | – | Vec\<TrashedFrom\> | the deleted items the caller may put back, from every box on their table that isn't sealed, last deleted first |
| DELETE | /api/boxes/{id}/trash/{item_id} | – | 204 | whoever may delete the item: a deleted item, and its picture, for good |
| DELETE | /api/trash/{id} | – | 204 | owner only: a deleted box for good, with everything in it |
| GET | /api/images/usage | – | ImageUsage | how much the caller's images take up, of `MAX_USER_IMAGE_BYTES` (100 MiB). An upload that doesn't fit gets 403. Deleted pictures count until deleted for good |
| POST | /api/boxes/{id}/restore | – | MemoryBox | owner only: back with its contents and shares |
| PUT | /api/presence | PresenceRequest | Vec\<BoxPresence\> | which box is open in this tab (needs `X-Storykeep-Client`); answers with who has which of the caller's boxes open |
| POST | /api/images | multipart, field `file` | 201 ImageInfo | ≤ MAX_IMAGE_BYTES, ALLOWED_IMAGE_TYPES; type is sniffed from the bytes, not trusted from the client |
| GET | /api/images/{id} | – | image bytes | uploader, or anyone who can see a box containing it. `Cache-Control: private, max-age=31536000, immutable` |
| GET | /api/health | – | 200 "ok" | *public* |
| POST | /api/events/ticket | – | EventTicket | a one-time ticket for the event socket, good for 30 s |
| GET | /api/events/socket?ticket=… | – | WebSocket | live updates, see below. The ticket is the auth (no cookie needed); 401 if unknown, used or expired |

## Seals

A box can be sealed as a time capsule and a note as a letter (`opens_at` when creating it).
Until it is opened the server gives the contents to nobody, owner and author included: a capsule's
detail lists only what lies on its lid and every route about its items answers 409, its pictures
404; a letter's `body` comes empty. It opens only when somebody opens it at or after `opens_at`
(by the server's clock), and can't be sealed again. The database checks that too
(`memory_boxes_seal_check`). The text is not encrypted: whoever runs the database can read it.

## Deleted things

Deleting a box or an item only marks it (`deleted_at`): every query must leave those out.
They can be put back for 30 days (`limits::TRASH_DAYS`); then the hourly clean-up removes
them for good, and their pictures with them.

## Roles

A box has one owner. Everybody it is shared with has one of three roles, chosen by the owner
and changeable at any time (`BoxRole` in `crates/shared`, stored in `box_shares.role`):

| | viewer | contributor | editor | owner |
|---|---|---|---|---|
| look inside, arrange their own table, take the box off it | ✓ | ✓ | ✓ | ✓ |
| add items, edit / delete their own, move any item | | ✓ | ✓ | ✓ |
| edit / delete anybody's items, rename and restyle the box | | | ✓ | ✓ |
| share, change roles, delete the box | | | | ✓ |

The server checks the role on every request. The client only hides what isn't allowed.

## Live updates

While in the room the client keeps a WebSocket open on `/api/events/socket`. It gets
the ticket first, with a normal authenticated request that carries the CSRF header, so
another site can't open a socket as the user. This also works behind proxies that don't
pass cookies on to WebSockets. The server sends JSON text frames, each a
`ServerEvent`. The first is `hello`, which carries the socket's `client_id`. The client
sends it as `X-Storykeep-Client` on its requests, and changes made by those requests
aren't echoed back to that socket. The server pings every 30 s and checks the session
each time. A socket whose session has ended (logout, expiry) is closed.

| Event | To | Client does |
|---|---|---|
| `connections` | both sides of a request / accept / removal; everybody who sees my name when I change it | `GET /api/connections` |
| `boxes` | a box's members when it is deleted; the user a box is shared with or unshared from, or whose role in it changes; both sides when a connection is removed; my other tabs on create / placement; everybody who sees my name when I change it | `GET /api/boxes` |
| `box_shares` | my other tabs when I share / unshare or change a role; the owner when someone takes a box shared with them off their table | `GET /api/boxes/{id}` if open |
| `box_updated` | box members on rename / restyle | takes name, style, appearance |
| `item_created`, `item_updated`, `item_deleted` | box members | applies the item (open box contents, or a shut box's `on_lid` / `item_count`) |
| `presence` | box members when somebody opens or shuts the box (or their tab closes) | takes it unless it knows a higher `version` |

Events carry only what's the same for every viewer. Anything per user (a box's role
and placement) is fetched again. After a reconnect the client fetches everything again,
because it may have missed events.
