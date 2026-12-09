CREATE TABLE index_counts (
    kind TEXT NOT NULL,
    scope TEXT NOT NULL,
    value INTEGER NOT NULL CHECK(value >= 0),
    PRIMARY KEY(kind,scope)
) WITHOUT ROWID;
INSERT INTO index_counts VALUES
    ('documents','',(SELECT COUNT(*) FROM documents)),
    ('chunks','',(SELECT COUNT(*) FROM chunks)),
    ('embedded_chunks','',(SELECT COUNT(DISTINCT chunk_id) FROM embeddings));
INSERT INTO index_counts
    SELECT 'root_documents',root_id,COUNT(*) FROM documents GROUP BY root_id;
INSERT INTO index_counts
    SELECT 'namespace_embeddings',namespace,COUNT(*) FROM embeddings GROUP BY namespace;

CREATE TRIGGER index_count_document_insert AFTER INSERT ON documents BEGIN
    UPDATE index_counts SET value=value+1 WHERE kind='documents' AND scope='';
    INSERT INTO index_counts VALUES('root_documents',NEW.root_id,1)
        ON CONFLICT(kind,scope) DO UPDATE SET value=value+1;
END;
CREATE TRIGGER index_count_document_delete AFTER DELETE ON documents BEGIN
    UPDATE index_counts SET value=value-1 WHERE kind='documents' AND scope='';
    UPDATE index_counts SET value=value-1 WHERE kind='root_documents' AND scope=OLD.root_id;
    DELETE FROM index_counts WHERE kind='root_documents' AND scope=OLD.root_id AND value=0;
END;
CREATE TRIGGER index_count_document_move AFTER UPDATE OF root_id ON documents
WHEN OLD.root_id<>NEW.root_id BEGIN
    UPDATE index_counts SET value=value-1 WHERE kind='root_documents' AND scope=OLD.root_id;
    DELETE FROM index_counts WHERE kind='root_documents' AND scope=OLD.root_id AND value=0;
    INSERT INTO index_counts VALUES('root_documents',NEW.root_id,1)
        ON CONFLICT(kind,scope) DO UPDATE SET value=value+1;
END;
CREATE TRIGGER index_count_chunk_insert AFTER INSERT ON chunks BEGIN
    UPDATE index_counts SET value=value+1 WHERE kind='chunks' AND scope='';
END;
CREATE TRIGGER index_count_chunk_delete AFTER DELETE ON chunks BEGIN
    UPDATE index_counts SET value=value-1 WHERE kind='chunks' AND scope='';
END;
CREATE TRIGGER index_count_embedding_insert AFTER INSERT ON embeddings BEGIN
    INSERT INTO index_counts VALUES('namespace_embeddings',NEW.namespace,1)
        ON CONFLICT(kind,scope) DO UPDATE SET value=value+1;
    UPDATE index_counts SET value=value+1 WHERE kind='embedded_chunks' AND scope=''
        AND NOT EXISTS(SELECT 1 FROM embeddings WHERE chunk_id=NEW.chunk_id AND namespace<>NEW.namespace);
END;
CREATE TRIGGER index_count_embedding_delete AFTER DELETE ON embeddings BEGIN
    UPDATE index_counts SET value=value-1 WHERE kind='namespace_embeddings' AND scope=OLD.namespace;
    DELETE FROM index_counts WHERE kind='namespace_embeddings' AND scope=OLD.namespace AND value=0;
    UPDATE index_counts SET value=value-1 WHERE kind='embedded_chunks' AND scope=''
        AND NOT EXISTS(SELECT 1 FROM embeddings WHERE chunk_id=OLD.chunk_id);
END;
CREATE TRIGGER index_count_embedding_move AFTER UPDATE OF namespace,chunk_id ON embeddings
WHEN OLD.namespace<>NEW.namespace OR OLD.chunk_id<>NEW.chunk_id BEGIN
    UPDATE index_counts SET value=value-1 WHERE kind='namespace_embeddings' AND scope=OLD.namespace
        AND OLD.namespace<>NEW.namespace;
    DELETE FROM index_counts WHERE kind='namespace_embeddings' AND scope=OLD.namespace AND value=0;
    INSERT INTO index_counts SELECT 'namespace_embeddings',NEW.namespace,1 WHERE OLD.namespace<>NEW.namespace
        ON CONFLICT(kind,scope) DO UPDATE SET value=value+1;
    UPDATE index_counts SET value=value-1 WHERE kind='embedded_chunks' AND scope=''
        AND OLD.chunk_id<>NEW.chunk_id
        AND NOT EXISTS(SELECT 1 FROM embeddings WHERE chunk_id=OLD.chunk_id);
    UPDATE index_counts SET value=value+1 WHERE kind='embedded_chunks' AND scope=''
        AND OLD.chunk_id<>NEW.chunk_id
        AND NOT EXISTS(SELECT 1 FROM embeddings WHERE chunk_id=NEW.chunk_id AND namespace<>NEW.namespace);
END;
