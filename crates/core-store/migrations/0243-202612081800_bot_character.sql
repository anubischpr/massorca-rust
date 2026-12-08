-- Per-bot character (ADR 0249): each bot stores one of the six character shapes.
ALTER TABLE bots ADD COLUMN character TEXT NOT NULL DEFAULT 'triangle';

-- Deterministically assign one of the six characters to existing bots in creation order per team.
UPDATE bots
SET character = CASE (
    (
        SELECT COUNT(*)
        FROM bots AS b2
        WHERE b2.team_id = bots.team_id
          AND (b2.created_at < bots.created_at OR (b2.created_at = bots.created_at AND b2.id < bots.id))
    ) % 6
)
    WHEN 0 THEN 'square'
    WHEN 1 THEN 'circle'
    WHEN 2 THEN 'triangle'
    WHEN 3 THEN 'hexagon'
    WHEN 4 THEN 'diamond'
    ELSE 'blob'
END;

-- Normalize legacy 'star' values to 'blob'.
UPDATE teams SET character = 'blob' WHERE character = 'star';
UPDATE bots SET character = 'blob' WHERE character = 'star';
