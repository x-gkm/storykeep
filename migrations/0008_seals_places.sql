-- Time capsules: a box shut until a moment its owner chose. It can be opened once that
-- has come, and once opened it is an ordinary box for good (it can't be sealed again).
ALTER TABLE memory_boxes ADD COLUMN sealed_until timestamptz;
ALTER TABLE memory_boxes ADD COLUMN seal_opened_at timestamptz;
ALTER TABLE memory_boxes ADD CONSTRAINT memory_boxes_seal_check
    CHECK (seal_opened_at IS NULL OR (sealed_until IS NOT NULL AND seal_opened_at >= sealed_until));

-- Sealed letters: a note nobody can read until then, in the same way.
ALTER TABLE box_items ADD COLUMN sealed_until timestamptz;
ALTER TABLE box_items ADD COLUMN seal_opened_at timestamptz;
ALTER TABLE box_items ADD CONSTRAINT box_items_seal_check
    CHECK (seal_opened_at IS NULL OR (sealed_until IS NOT NULL AND seal_opened_at >= sealed_until));

-- Places: a point on the map with a name (`title`).
ALTER TABLE box_items ADD COLUMN lat double precision;
ALTER TABLE box_items ADD COLUMN lon double precision;
ALTER TABLE box_items DROP CONSTRAINT box_items_kind_check;
ALTER TABLE box_items ADD CONSTRAINT box_items_kind_check CHECK (kind IN ('note', 'image', 'place'));
ALTER TABLE box_items DROP CONSTRAINT box_items_check;
ALTER TABLE box_items ADD CONSTRAINT box_items_content_check CHECK (
    (kind = 'note'  AND title IS NOT NULL AND body IS NOT NULL AND image_id IS NULL) OR
    (kind = 'image' AND image_id IS NOT NULL AND caption IS NOT NULL) OR
    (kind = 'place' AND title IS NOT NULL AND image_id IS NULL
        AND lat BETWEEN -90 AND 90 AND lon BETWEEN -180 AND 180
        AND lat IS NOT NULL AND lon IS NOT NULL)
);
ALTER TABLE box_items ADD CONSTRAINT box_items_only_notes_sealed
    CHECK (sealed_until IS NULL OR kind = 'note');
