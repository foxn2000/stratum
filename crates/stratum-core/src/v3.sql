-- Preserve raw summaries. Group verbatim Win32 paths with ordinary paths
-- without changing the indexed lookup plan or the identity of any session.
DROP INDEX by_project;
ALTER TABLE sessions DROP COLUMN cwd;
ALTER TABLE sessions ADD COLUMN project_path TEXT AS (
    CASE WHEN lower(substr(directory,1,8)) = '//?/unc/' THEN '//' || substr(directory,9)
         WHEN substr(directory,1,4) = '//?/' THEN substr(directory,5)
         ELSE directory END
);
ALTER TABLE sessions ADD COLUMN cwd TEXT AS (
    CASE WHEN project_path = '' THEN ''
         WHEN rtrim(project_path, '/') = '' THEN '/'
         WHEN project_path GLOB '[A-Za-z]:/*' AND length(rtrim(project_path, '/')) = 2
              THEN substr(project_path, 1, 3)
         ELSE rtrim(project_path, '/') END
);
CREATE INDEX by_project ON sessions(cwd, started_at_ms DESC, id, error_count,
    harness, status, source_kind, dataset_name, model, parent_id);
-- A captured rollout filename uses forward slashes even on Windows.
ALTER TABLE sessions ADD COLUMN rollout_path TEXT AS (
    replace(replace(replace(source_path, '\', '/'), '//?/UNC/', '//'), '//?/', '')
);
CREATE INDEX by_rollout ON sessions(rollout_path);
PRAGMA user_version = 3;
