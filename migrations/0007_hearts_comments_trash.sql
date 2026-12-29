-- Hearts and comments on the notes and photos in a box.
CREATE TABLE item_hearts (
    item_id    uuid NOT NULL REFERENCES box_items(id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (item_id, user_id)
);
CREATE TABLE item_comments (
    id         uuid PRIMARY KEY,
    item_id    uuid NOT NULL REFERENCES box_items(id) ON DELETE CASCADE,
    author_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body       text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX item_comments_item_idx ON item_comments(item_id, created_at);

-- Deleted boxes and items can be put back for a while (`limits::TRASH_DAYS`); then the
-- server removes them for good.
ALTER TABLE memory_boxes ADD COLUMN deleted_at timestamptz;
ALTER TABLE box_items ADD COLUMN deleted_at timestamptz;
CREATE INDEX memory_boxes_deleted_idx ON memory_boxes(deleted_at) WHERE deleted_at IS NOT NULL;
CREATE INDEX box_items_deleted_idx ON box_items(deleted_at) WHERE deleted_at IS NOT NULL;
