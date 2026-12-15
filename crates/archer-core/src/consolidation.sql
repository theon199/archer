CREATE TABLE memory_feedback (
    memory_id INTEGER PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
    rating INTEGER NOT NULL CHECK(rating IN(-1,1))
);
-- The queue references existing user turns, never a second copy of their contents.
CREATE TABLE learning_queue (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    scope TEXT,
    endpoint TEXT NOT NULL,
    urgent INTEGER NOT NULL,
    review INTEGER NOT NULL,
    queued_at INTEGER NOT NULL,
    due_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX learning_by_chat ON learning_queue(conversation_id,scope,urgent,message_id);
CREATE INDEX learning_due ON learning_queue(due_at,retry_at);
CREATE TRIGGER learning_exclude AFTER INSERT ON memory_excluded_messages BEGIN
    DELETE FROM learning_queue WHERE message_id=new.message_id;
END;
CREATE TRIGGER learning_pause AFTER INSERT ON memory_paused BEGIN
    DELETE FROM learning_queue WHERE conversation_id=new.conversation_id;
END;
-- Approval-only must also apply to work queued before a change in preferences.
CREATE TRIGGER learning_review AFTER INSERT ON kv WHEN new.key='memory_approval' AND new.value='1' BEGIN
    UPDATE learning_queue SET review=1;
END;
-- An ephemeral pointer for resolving short follow-ups. Reset on workspace or privacy changes.
CREATE TABLE memory_focus (
    conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    scope TEXT,
    touched INTEGER NOT NULL
);
CREATE TRIGGER focus_pause AFTER INSERT ON memory_paused BEGIN
    DELETE FROM memory_focus WHERE conversation_id=new.conversation_id;
END;
CREATE TRIGGER focus_move AFTER UPDATE OF working_folder ON conversations
WHEN old.working_folder IS NOT new.working_folder BEGIN
    DELETE FROM memory_focus WHERE conversation_id=new.id;
END;
CREATE TRIGGER focus_exclude AFTER INSERT ON memory_excluded_messages BEGIN
    DELETE FROM memory_focus WHERE message_id=new.message_id;
END;
