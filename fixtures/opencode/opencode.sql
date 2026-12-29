CREATE TABLE session_v2 (
  id TEXT PRIMARY KEY, parent_id TEXT, fork_session_id TEXT, fork_boundary INTEGER,
  directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER
);
CREATE TABLE session_message (
  id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER,
  time_created INTEGER, time_updated INTEGER, data TEXT
);
CREATE TABLE session_part (
  message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, call_id TEXT,
  time_created INTEGER, time_updated INTEGER, data TEXT
);
CREATE TABLE session (
  id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
  time_created INTEGER, time_updated INTEGER
);
CREATE TABLE message (
  id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT
);
CREATE TABLE part (
  id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
  time_created INTEGER, time_updated INTEGER, data TEXT
);

INSERT INTO session_v2 VALUES ('v2-session', NULL, NULL, NULL, '/work/v2', 'V2 fixture', 1767225600000, 1767225602000);
INSERT INTO session_v2 VALUES ('v2-child', 'v2-session', NULL, NULL, '/work/v2', 'V2 child', 1767225601000, 1767225601000);
INSERT INTO session_message VALUES ('v2-user', 'v2-session', 'user', 1, 1767225600000, 1767225600000, '{"text":"Inspect v2 data","time":{"created":1767225600000}}');
INSERT INTO session_message VALUES ('v2-assistant', 'v2-session', 'assistant', 2, 1767225600001, 1767225600002, '{"content":[],"credentialID":"credential-fixture-id","model":{"id":"example-model","providerID":"example-provider"},"tokens":{"input":10,"output":5,"reasoning":2,"cache":{"read":3}},"cost":0.2}');
INSERT INTO session_part VALUES ('v2-assistant', 'v2-session', 1, 'reasoning', NULL, 1767225600001, 1767225600001, '{"type":"reasoning","text":"Use the v2 tool state."}');
INSERT INTO session_part VALUES ('v2-assistant', 'v2-session', 2, 'tool', 'v2-call', 1767225600001, 1767225600002, '{"type":"tool","id":"v2-call","name":"bash","state":{"status":"completed","input":{"command":"printf v2"},"content":[{"type":"text","text":"v2 output"}]},"time":{"created":1767225600001,"completed":1767225600002}}');

INSERT INTO session VALUES ('legacy-session', NULL, '/work/legacy', 'Legacy fixture', 1767225500000, 1767225502000);
INSERT INTO message VALUES ('legacy-user', 'legacy-session', 1767225500000, 1767225500000, '{"role":"user"}');
INSERT INTO message VALUES ('legacy-assistant', 'legacy-session', 1767225500001, 1767225500002, '{"role":"assistant","modelID":"legacy-model","providerID":"legacy-provider","tokens":{"input":4,"output":2}}');
INSERT INTO part VALUES ('legacy-part-1', 'legacy-user', 'legacy-session', 1767225500000, 1767225500000, '{"type":"text","text":"Inspect legacy data"}');
INSERT INTO part VALUES ('legacy-part-2', 'legacy-assistant', 'legacy-session', 1767225500001, 1767225500002, '{"type":"tool","callID":"legacy-call","tool":"bash","state":{"status":"completed","input":{"command":"printf legacy"},"output":"legacy output sk-fixture123456"}}');
