-- Only rectangular box models remain: oval and six-sided boxes become the nearest one.
ALTER TABLE memory_boxes DROP CONSTRAINT memory_boxes_style_check;
UPDATE memory_boxes SET style = CASE style
    WHEN 'dome_tin' THEN 'chest'
    WHEN 'round_tin' THEN 'classic'
    WHEN 'hexagon' THEN 'classic'
    ELSE style
END
WHERE style IN ('dome_tin', 'round_tin', 'hexagon');
ALTER TABLE memory_boxes ADD CONSTRAINT memory_boxes_style_check
    CHECK (style IN ('classic', 'chest', 'peaked'));
