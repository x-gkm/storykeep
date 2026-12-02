-- Every user arranges their own tabletop: where they put a box (owned or shared with
-- them). storykeep_shared::BoxPlacement; no row = laid out automatically by the client.
CREATE TABLE box_placements (
    box_id     uuid NOT NULL REFERENCES memory_boxes(id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    placement  jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (box_id, user_id)
);
CREATE INDEX box_placements_user_idx ON box_placements(user_id);
