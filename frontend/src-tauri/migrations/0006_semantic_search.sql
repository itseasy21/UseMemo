-- 0006_semantic_search.sql
--
-- Local semantic search index. Embeddings are generated and stored only on-device.
CREATE TABLE meeting_embedding_state (
    meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    model_id TEXT NOT NULL,
    document_hash TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (meeting_id, model_id)
);

CREATE TABLE meeting_embedding_chunks (
    id TEXT PRIMARY KEY,
    meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    model_id TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    content TEXT NOT NULL,
    embedding BLOB NOT NULL,
    dimensions INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (meeting_id, model_id, chunk_index)
);

CREATE INDEX idx_embedding_chunks_model ON meeting_embedding_chunks (model_id, meeting_id);
