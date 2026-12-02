-- Boxes are metal box models now: `shape` (cube, sphere, …) becomes `style`.
ALTER TABLE memory_boxes RENAME COLUMN shape TO style;
ALTER TABLE memory_boxes DROP CONSTRAINT IF EXISTS memory_boxes_shape_check;
UPDATE memory_boxes SET style = CASE style
    WHEN 'cube' THEN 'classic'
    WHEN 'capsule' THEN 'chest'
    WHEN 'cone' THEN 'peaked'
    WHEN 'cylinder' THEN 'round_tin'
    WHEN 'sphere' THEN 'dome_tin'
    WHEN 'torus' THEN 'hexagon'
    ELSE 'classic'
END;
ALTER TABLE memory_boxes ADD CONSTRAINT memory_boxes_style_check
    CHECK (style IN ('classic', 'chest', 'peaked', 'round_tin', 'dome_tin', 'hexagon'));
