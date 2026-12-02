-- Boxes sit on one shared tabletop laid out by the client: no more per-box placement.
ALTER TABLE memory_boxes DROP COLUMN placement;

-- Where an item lies inside its box (storykeep_shared::ItemTransform); NULL = not yet placed.
ALTER TABLE box_items ADD COLUMN transform jsonb;
