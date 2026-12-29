-- What someone a box is shared with may do in it. Until now everybody could add things,
-- edit their own and move anything: that is 'contributor'.
ALTER TABLE box_shares ADD COLUMN role text NOT NULL DEFAULT 'contributor'
    CHECK (role IN ('viewer', 'contributor', 'editor'));
-- New shares always say which.
ALTER TABLE box_shares ALTER COLUMN role DROP DEFAULT;
