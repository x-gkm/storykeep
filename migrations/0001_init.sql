-- Storykeep initial schema.

CREATE EXTENSION IF NOT EXISTS citext;

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    username      citext NOT NULL UNIQUE,
    password_hash text NOT NULL,
    display_name  text NOT NULL,
    -- The preshared name other users type to find this user.
    find_name     citext NOT NULL UNIQUE,
    created_at    timestamptz NOT NULL DEFAULT now()
);

-- Session cookies. The cookie holds a random token; only its SHA-256 is stored.
CREATE TABLE sessions (
    token_hash   bytea PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);
CREATE INDEX sessions_user_id_idx ON sessions(user_id);
CREATE INDEX sessions_expires_at_idx ON sessions(expires_at);

-- Connection between two users. One row per pair regardless of direction:
-- (least(a,b), greatest(a,b)) is unique.
CREATE TABLE connections (
    id           uuid PRIMARY KEY,
    requester_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    addressee_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    status       text NOT NULL CHECK (status IN ('pending', 'accepted')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    accepted_at  timestamptz,
    CHECK (requester_id <> addressee_id)
);
CREATE UNIQUE INDEX connections_pair_idx
    ON connections (LEAST(requester_id, addressee_id), GREATEST(requester_id, addressee_id));
CREATE INDEX connections_addressee_idx ON connections(addressee_id);

CREATE TABLE memory_boxes (
    id         uuid PRIMARY KEY,
    owner_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name       text NOT NULL,
    shape      text NOT NULL CHECK (shape IN ('cube', 'sphere', 'cylinder', 'capsule', 'torus', 'cone')),
    -- storykeep_shared::Appearance
    appearance jsonb NOT NULL,
    -- storykeep_shared::Placement
    placement  jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX memory_boxes_owner_idx ON memory_boxes(owner_id);

-- Boxes shared with other (connected) users.
CREATE TABLE box_shares (
    box_id     uuid NOT NULL REFERENCES memory_boxes(id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (box_id, user_id)
);
CREATE INDEX box_shares_user_idx ON box_shares(user_id);

-- Uploaded images. Bytes live in S3 (SeaweedFS) under `s3_key`.
CREATE TABLE images (
    id           uuid PRIMARY KEY,
    owner_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    s3_key       text NOT NULL UNIQUE,
    content_type text NOT NULL,
    size_bytes   bigint NOT NULL,
    width        integer,
    height       integer,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX images_owner_idx ON images(owner_id);

CREATE TABLE box_items (
    id         uuid PRIMARY KEY,
    box_id     uuid NOT NULL REFERENCES memory_boxes(id) ON DELETE CASCADE,
    author_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('note', 'image')),
    -- note
    title      text,
    body       text,
    -- image
    image_id   uuid REFERENCES images(id) ON DELETE RESTRICT,
    caption    text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (
        (kind = 'note'  AND title IS NOT NULL AND body IS NOT NULL AND image_id IS NULL) OR
        (kind = 'image' AND image_id IS NOT NULL AND caption IS NOT NULL)
    )
);
CREATE INDEX box_items_box_idx ON box_items(box_id, created_at);
CREATE INDEX box_items_image_idx ON box_items(image_id);
