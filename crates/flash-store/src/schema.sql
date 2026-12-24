PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
PRAGMA foreign_keys=ON;
PRAGMA cache_size=-2048;
CREATE TABLE IF NOT EXISTS session(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS dir_encoding(pkey TEXT PRIMARY KEY,encoding TEXT NOT NULL);

-- Effective state is a stable identity plus a path. A deleted note keeps its
-- previous path so an explicit deletion can be distinguished from a missing disk.
CREATE TABLE IF NOT EXISTS notes(
    rowid INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, path TEXT NOT NULL,
    pkey TEXT NOT NULL, title TEXT NOT NULL, modified INTEGER NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER, trash_blob TEXT, automatic INTEGER NOT NULL DEFAULT 1,
    mtime_ns INTEGER, size INTEGER, indexed INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS live_path ON notes(pkey) WHERE deleted IS NULL;
CREATE INDEX IF NOT EXISTS note_sort ON notes(deleted,pinned DESC,modified DESC);
CREATE VIRTUAL TABLE IF NOT EXISTS note_text USING fts5(body,tokenize='trigram');

-- A small redo record bridges the non-transactional file rename and SQL commit.
CREATE TABLE IF NOT EXISTS pending(
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, old_path TEXT, new_path TEXT,
    blob TEXT, hash BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS drafts(
    key TEXT PRIMARY KEY, path TEXT, revision INTEGER NOT NULL, modified INTEGER NOT NULL,
    format TEXT NOT NULL, file TEXT
);
CREATE TABLE IF NOT EXISTS history(
    id INTEGER PRIMARY KEY AUTOINCREMENT, note TEXT, pkey TEXT NOT NULL,
    modified INTEGER NOT NULL, reason TEXT NOT NULL, file TEXT NOT NULL,
    format TEXT NOT NULL, bytes INTEGER NOT NULL, automatic INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS version_note ON history(note,id DESC);
CREATE INDEX IF NOT EXISTS version_path ON history(pkey,id DESC);
