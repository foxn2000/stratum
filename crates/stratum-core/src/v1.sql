-- Virtual generated columns can be added without rebuilding sessions, so rowids,
-- FTS metadata, event foreign keys and source cursors all survive the upgrade.
ALTER TABLE sessions ADD COLUMN source_kind TEXT AS (summary ->> 'source_kind');
ALTER TABLE sessions ADD COLUMN dataset_name TEXT AS (summary ->> 'dataset_name');
ALTER TABLE sessions ADD COLUMN model TEXT AS (trim(summary ->> 'model'));
ALTER TABLE sessions ADD COLUMN directory TEXT AS (replace(coalesce(summary ->> 'cwd',''), '\', '/'));
ALTER TABLE sessions ADD COLUMN cwd TEXT AS (
    CASE WHEN directory = '' THEN ''
         WHEN rtrim(directory, '/') = '' THEN '/'
         WHEN directory GLOB '[A-Za-z]:/*' AND length(rtrim(directory, '/')) = 2
              THEN substr(directory, 1, 3)
         ELSE rtrim(directory, '/') END
);
ALTER TABLE sessions ADD COLUMN duration_ms INTEGER AS (summary ->> 'duration_ms');
ALTER TABLE sessions ADD COLUMN step_count INTEGER AS (summary ->> 'step_count');
ALTER TABLE sessions ADD COLUMN error_count INTEGER AS (summary ->> 'error_count');
ALTER TABLE sessions ADD COLUMN subagent_count INTEGER AS (summary ->> 'subagent_count');
ALTER TABLE sessions ADD COLUMN title TEXT AS (summary ->> 'title');

CREATE INDEX by_source_kind ON sessions(source_kind, started_at_ms DESC, id);
CREATE INDEX by_dataset ON sessions(dataset_name, started_at_ms DESC, id) WHERE dataset_name IS NOT NULL;
CREATE INDEX by_model ON sessions(model, started_at_ms DESC, id);
CREATE INDEX by_project ON sessions(cwd, started_at_ms DESC, id, error_count,
    harness, status, source_kind, dataset_name, model, parent_id);
CREATE INDEX by_duration ON sessions(duration_ms DESC, id);
CREATE INDEX by_steps ON sessions(step_count DESC, id);
CREATE INDEX by_errors ON sessions(error_count DESC, id);
CREATE INDEX by_title ON sessions(title COLLATE NOCASE, id);
CREATE INDEX by_error_flag ON sessions((error_count > 0), started_at_ms DESC, id);
CREATE INDEX by_subagents ON sessions(subagent_count, id) WHERE subagent_count > 0;
-- Cover combinations of filters without re-evaluating virtual columns on each row.
DROP INDEX by_time;
CREATE INDEX by_time ON sessions(started_at_ms DESC, id, parent_id, harness,
    status, source_kind, model, dataset_name, error_count, duration_ms, step_count);
DROP INDEX by_parent;
CREATE INDEX by_parent ON sessions(parent_id, started_at_ms DESC, id) WHERE parent_id IS NOT NULL;
CREATE INDEX by_capture ON invocations(target, captured);
CREATE INDEX by_linked_parent ON invocations(parent_id) WHERE edge IS NOT NULL;
PRAGMA user_version = 1;
