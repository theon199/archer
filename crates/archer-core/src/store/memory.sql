ALTER TABLE memories ADD COLUMN category TEXT NOT NULL DEFAULT 'Knowledge';
ALTER TABLE memories ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
ALTER TABLE memories ADD COLUMN entities TEXT NOT NULL DEFAULT '[]';
ALTER TABLE memories ADD COLUMN subject TEXT NOT NULL DEFAULT '';
ALTER TABLE memories ADD COLUMN predicate TEXT NOT NULL DEFAULT '';
ALTER TABLE memories ADD COLUMN value TEXT NOT NULL DEFAULT '';
ALTER TABLE memories ADD COLUMN scope TEXT;
ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN confirmed_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN evidence_count INTEGER NOT NULL DEFAULT 1;
ALTER TABLE memories ADD COLUMN source_message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL;
-- Forgetting the latest fact must never reactivate its earlier versions.
ALTER TABLE memories ADD COLUMN superseded_by INTEGER REFERENCES memories(id) ON DELETE CASCADE;
ALTER TABLE memories ADD COLUMN replaces INTEGER REFERENCES memories(id) ON DELETE SET NULL;
ALTER TABLE memories ADD COLUMN normalized TEXT NOT NULL DEFAULT '';
CREATE INDEX memories_identity ON memories(normalized, scope) WHERE superseded_by IS NULL;
CREATE INDEX memories_current ON memories(status, scope, superseded_by);
CREATE INDEX memories_relation ON memories(scope, subject, predicate);
CREATE INDEX memories_successor ON memories(superseded_by);
CREATE INDEX memories_predecessor ON memories(replaces);
CREATE INDEX memories_source ON memories(source_message_id);
CREATE TABLE memory_evidence (
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    observed_at INTEGER NOT NULL,
    PRIMARY KEY(memory_id, message_id)
);
CREATE INDEX evidence_by_message ON memory_evidence(message_id);
CREATE TABLE memory_revisions (
    id INTEGER PRIMARY KEY,
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    content TEXT NOT NULL,
    revised_at INTEGER NOT NULL
);
CREATE INDEX revisions_by_memory ON memory_revisions(memory_id);
CREATE TABLE memory_entities (
    memory_id INTEGER NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    entity TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY(memory_id, entity)
);
CREATE INDEX entities_by_name ON memory_entities(entity, memory_id);
CREATE TABLE memory_embeddings (
    memory_id INTEGER PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    vector BLOB NOT NULL
);
CREATE VIRTUAL TABLE memory_fts USING fts5(content, subject, predicate, value, tags, entities, category, tokenize='porter unicode61');
CREATE TRIGGER memory_index_insert AFTER INSERT ON memories BEGIN
    INSERT INTO memory_fts(rowid,content,subject,predicate,value,tags,entities,category)
        VALUES(new.id,new.content,new.subject,new.predicate,new.value,new.tags,new.entities,new.category);
    INSERT OR IGNORE INTO memory_entities SELECT new.id,value FROM json_each(new.entities);
END;
CREATE TRIGGER memory_index_update AFTER UPDATE OF content,subject,predicate,value,tags,entities,category ON memories BEGIN
    DELETE FROM memory_embeddings WHERE memory_id=old.id;
    DELETE FROM memory_entities WHERE memory_id=old.id;
    INSERT OR IGNORE INTO memory_entities SELECT new.id,value FROM json_each(new.entities);
    DELETE FROM memory_fts WHERE rowid=old.id;
    INSERT INTO memory_fts(rowid,content,subject,predicate,value,tags,entities,category)
        VALUES(new.id,new.content,new.subject,new.predicate,new.value,new.tags,new.entities,new.category);
END;
CREATE TRIGGER memory_index_delete AFTER DELETE ON memories BEGIN
    DELETE FROM memory_fts WHERE rowid=old.id;
END;
