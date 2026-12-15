CREATE TABLE memory_paused (
    conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE TABLE memory_usage (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    reason TEXT NOT NULL,
    PRIMARY KEY (message_id, memory_id)
);
CREATE INDEX usage_by_fact ON memory_usage(memory_id);
CREATE TABLE memory_excluded_messages (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);
CREATE INDEX memory_latest ON memories(confirmed_at DESC);
