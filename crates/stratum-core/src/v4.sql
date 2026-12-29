-- v3 stripped the verbatim prefix but left a lowercase "unc/" in the key.
DROP INDEX by_rollout;
ALTER TABLE sessions DROP COLUMN rollout_path;
ALTER TABLE sessions ADD COLUMN source_slashes TEXT AS (replace(source_path, '\', '/'));
ALTER TABLE sessions ADD COLUMN rollout_path TEXT AS (
    CASE WHEN lower(substr(source_slashes,1,8)) = '//?/unc/' THEN '//' || substr(source_slashes,9)
         WHEN substr(source_slashes,1,4) = '//?/' THEN substr(source_slashes,5)
         ELSE source_slashes END
);
CREATE INDEX by_rollout ON sessions(rollout_path);

-- A session and its revision are replaced together, independently of byte offsets.
CREATE TABLE database_cursors (
    session_pk INTEGER PRIMARY KEY REFERENCES sessions(pk) ON DELETE CASCADE,
    updated_ms INTEGER NOT NULL,
    fingerprint INTEGER NOT NULL
);
UPDATE sources SET modified_ns=-1 WHERE path LIKE '%opencode.db';
PRAGMA user_version = 4;
