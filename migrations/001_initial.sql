CREATE TABLE IF NOT EXISTS principals (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE,
  role TEXT NOT NULL CHECK(role IN ('owner','dot')),
  credential_digest TEXT NOT NULL UNIQUE, credential_expires INTEGER NOT NULL,
  created_at INTEGER NOT NULL, revoked_at INTEGER
);
CREATE TABLE IF NOT EXISTS web_sessions (
  digest TEXT PRIMARY KEY, principal_id TEXT NOT NULL REFERENCES principals(id),
  csrf TEXT NOT NULL, expires_at INTEGER NOT NULL, last_seen INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS terminal_sessions (
  id TEXT PRIMARY KEY, owner_id TEXT NOT NULL REFERENCES principals(id),
  label TEXT NOT NULL, profile_id TEXT NOT NULL, boot_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('creating','detached','running','ended','interrupted','failed')),
  created_at INTEGER NOT NULL, last_attached_at INTEGER, ended_at INTEGER
);
CREATE TABLE IF NOT EXISTS request_dedup (
  principal_id TEXT NOT NULL REFERENCES principals(id), key TEXT NOT NULL,
  label TEXT NOT NULL, profile_id TEXT NOT NULL, session_id TEXT NOT NULL REFERENCES terminal_sessions(id),
  PRIMARY KEY(principal_id,key)
);
CREATE TABLE IF NOT EXISTS audit_events (
  id TEXT PRIMARY KEY, timestamp INTEGER NOT NULL, actor TEXT, session_id TEXT,
  action TEXT NOT NULL, outcome TEXT NOT NULL, reason_code TEXT, request_id TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS audit_timestamp ON audit_events(timestamp);
PRAGMA user_version = 1;
