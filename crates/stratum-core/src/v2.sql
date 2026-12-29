-- Keep phases, anomalies and prose out of the compact cohort scan.
CREATE TABLE session_analytics (
    session_pk INTEGER PRIMARY KEY REFERENCES sessions(pk) ON DELETE CASCADE,
    profile TEXT,
    insights TEXT,
    CHECK ((profile IS NULL) = (insights IS NULL))
);
-- Pending rows survive restarts. Fresh writes and replacements fill both fields.
INSERT INTO session_analytics(session_pk) SELECT pk FROM sessions;
CREATE INDEX pending_profiles ON session_analytics(session_pk) WHERE profile IS NULL;
-- Stream full-cohort denominators in sample order without decoding summary JSON.
CREATE INDEX by_cohort ON sessions(
    started_at_ms DESC, id, model, summary ->> 'reward', summary ->> 'resolved'
);
PRAGMA user_version = 2;
