-- One database serves all projects. The canonical path scopes both listing
-- and resuming, even when the caller supplies an explicit session ID.
CREATE TABLE sessions (
    id           TEXT PRIMARY KEY CHECK (
        length(id) = 30 AND substr(id, 1, 4) = 'ses_' AND
        substr(id, 5, 12) NOT GLOB '*[^0-9a-f]*' AND
        substr(id, 17) NOT GLOB '*[^0-9A-Za-z]*'
    ),
    project      TEXT NOT NULL,
    title        TEXT NOT NULL,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    last_turn_id INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX sessions_by_project ON sessions(project, last_turn_id DESC);

-- Parts preserve the order of interleaved assistant text and tool summaries.
-- The global turn ID also orders saves that happen within the same second.
CREATE TABLE turns (
    id         INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    prompt     TEXT NOT NULL,
    parts      TEXT NOT NULL CHECK (json_valid(parts) AND json_type(parts) = 'array')
) STRICT;

CREATE INDEX turns_by_session ON turns(session_id, id);
PRAGMA user_version = 2;
