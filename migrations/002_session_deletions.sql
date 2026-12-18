CREATE TABLE IF NOT EXISTS session_deletions (
  session_id TEXT PRIMARY KEY REFERENCES terminal_sessions(id),
  actor_id TEXT NOT NULL REFERENCES principals(id),
  deleted_at INTEGER NOT NULL
);
PRAGMA user_version = 2;
