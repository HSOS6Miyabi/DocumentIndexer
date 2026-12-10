use crate::types::{Conversation, DirectoryScope, Message};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub struct ConversationStore(Mutex<Connection>);

impl ConversationStore {
    pub fn open(directory: &Path) -> Result<Self> {
        let connection = Connection::open(directory.join("conversations.sqlite"))?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY, title TEXT NOT NULL, updated_at TEXT NOT NULL, directory TEXT);
            CREATE TABLE IF NOT EXISTS messages(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE, body TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS messages_conversation ON messages(conversation_id,seq);")?;
        let has_directory: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name='directory')",
            [],
            |row| row.get(0),
        )?;
        if !has_directory {
            connection.execute("ALTER TABLE conversations ADD COLUMN directory TEXT", [])?;
        }
        let has_roots: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name='root_ids')",
            [],
            |row| row.get(0),
        )?;
        if !has_roots {
            connection.execute(
                "ALTER TABLE conversations ADD COLUMN root_ids TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        connection.execute(
            "CREATE INDEX IF NOT EXISTS conversations_updated ON conversations(updated_at DESC,id DESC)",
            [],
        )?;
        Ok(Self(Mutex::new(connection)))
    }

    pub fn create(&self, title: &str) -> Result<Conversation> {
        let conversation = Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            title: clean_title(title),
            updated_at: chrono::Utc::now().to_rfc3339(),
            directory: None,
            root_ids: vec![],
            has_older_messages: false,
            messages: vec![],
        };
        self.0.lock().unwrap_or_else(|e| e.into_inner()).execute(
            "INSERT INTO conversations(id,title,updated_at) VALUES(?1,?2,?3)",
            params![conversation.id, conversation.title, conversation.updated_at],
        )?;
        Ok(conversation)
    }

    pub fn list(&self) -> Result<Vec<Conversation>> {
        self.list_page("", 0, 500)
    }

    pub(crate) fn list_page(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Conversation>> {
        let connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut statement = connection.prepare(
            "SELECT c.id,c.title,c.updated_at,c.directory,c.root_ids FROM conversations c
             WHERE ?1='' OR instr(lower(c.title),lower(?1))>0 OR EXISTS(
                 SELECT 1 FROM messages m WHERE m.conversation_id=c.id
                 AND instr(lower(json_extract(m.body,'$.content')),lower(?1))>0)
             ORDER BY c.updated_at DESC,c.id DESC LIMIT ?2 OFFSET ?3",
        )?;
        Ok(statement
            .query_map(
                params![query, i64::try_from(limit)?, i64::try_from(offset)?],
                read_conversation,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get(&self, id: &str) -> Result<Option<Conversation>> {
        self.load(id, -1, None, true)
    }

    pub(crate) fn get_recent(&self, id: &str, limit: usize) -> Result<Option<Conversation>> {
        self.get_page(id, limit, None)
    }

    pub(crate) fn get_page(
        &self,
        id: &str,
        limit: usize,
        before: Option<&str>,
    ) -> Result<Option<Conversation>> {
        self.load(id, i64::try_from(limit)?, before, true)
    }

    pub(crate) fn get_for_chat(&self, id: &str, limit: usize) -> Result<Option<Conversation>> {
        self.load(id, i64::try_from(limit)?, None, false)
    }

    fn load(
        &self,
        id: &str,
        limit: i64,
        before: Option<&str>,
        include_details: bool,
    ) -> Result<Option<Conversation>> {
        let connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut conversation = connection
            .query_row(
                "SELECT id,title,updated_at,directory,root_ids FROM conversations WHERE id=?1",
                [id],
                read_conversation,
            )
            .optional()?;
        if let Some(conversation) = &mut conversation {
            let before_seq = if let Some(before) = before {
                Some(
                    connection
                        .query_row(
                            "SELECT seq FROM messages WHERE conversation_id=?1 AND id=?2",
                            params![id, before],
                            |row| row.get::<_, i64>(0),
                        )
                        .optional()?
                        .context("历史消息不存在")?,
                )
            } else {
                None
            };
            let fetch_limit = if limit < 0 {
                -1
            } else {
                limit.saturating_add(1)
            };
            let mut statement = if !include_details {
                connection.prepare(
                    "SELECT json_remove(body,'$.reasoning','$.sources') FROM messages
                     WHERE conversation_id=?1 ORDER BY seq DESC LIMIT ?2",
                )?
            } else if before_seq.is_some() {
                connection.prepare(
                    "SELECT body FROM messages WHERE conversation_id=?1
                     AND seq<?2 ORDER BY seq DESC LIMIT ?3",
                )?
            } else {
                connection.prepare(
                    "SELECT body FROM messages WHERE conversation_id=?1
                     ORDER BY seq DESC LIMIT ?2",
                )?
            };
            let mut rows = match before_seq {
                Some(seq) => statement.query(params![id, seq, fetch_limit])?,
                None => statement.query(params![id, fetch_limit])?,
            };
            while let Some(row) = rows.next()? {
                if limit >= 0 && conversation.messages.len() == limit as usize {
                    conversation.has_older_messages = true;
                    break;
                }
                let body: String = row.get(0)?;
                conversation
                    .messages
                    .push(serde_json::from_str(&body).context("对话记录格式无效")?);
            }
            conversation.messages.reverse();
        }
        Ok(conversation)
    }

    pub fn append(&self, id: &str, message: &Message) -> Result<()> {
        self.append_message(id, message, None, None, || {})
    }

    pub(crate) fn append_with_completion(
        &self,
        id: &str,
        message: &Message,
        on_commit: impl FnOnce(),
    ) -> Result<()> {
        self.append_message(id, message, None, None, on_commit)
    }

    pub fn append_with_directory(
        &self,
        id: &str,
        message: &Message,
        directory: Option<&DirectoryScope>,
    ) -> Result<()> {
        let directory = serde_json::to_string(&directory)?;
        self.append_message(id, message, Some(directory), None, || {})
    }

    pub(crate) fn append_with_scope(
        &self,
        id: &str,
        message: &Message,
        directory: Option<&DirectoryScope>,
        root_ids: &[String],
    ) -> Result<()> {
        self.append_message(
            id,
            message,
            Some(serde_json::to_string(&directory)?),
            Some(serde_json::to_string(root_ids)?),
            || {},
        )
    }

    fn append_message(
        &self,
        id: &str,
        message: &Message,
        directory: Option<String>,
        root_ids: Option<String>,
        on_commit: impl FnOnce(),
    ) -> Result<()> {
        let mut connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO messages(id,conversation_id,body) VALUES(?1,?2,?3)",
            params![message.id, id, serde_json::to_string(message)?],
        )?;
        let changed = transaction.execute(
            "UPDATE conversations SET updated_at=?2,directory=CASE WHEN ?3 THEN ?4 ELSE directory END,
             root_ids=COALESCE(?5,root_ids) WHERE id=?1",
            params![id, chrono::Utc::now().to_rfc3339(), directory.is_some(), directory, root_ids],
        )?;
        ensure!(changed == 1, "对话不存在");
        transaction.commit()?;
        // Release the generation reservation before history readers can observe the answer.
        on_commit();
        drop(connection);
        Ok(())
    }

    pub fn rename(&self, id: &str, title: &str) -> Result<()> {
        let changed = self.0.lock().unwrap_or_else(|e| e.into_inner()).execute(
            "UPDATE conversations SET title=?2,updated_at=?3 WHERE id=?1",
            params![id, clean_title(title), chrono::Utc::now().to_rfc3339()],
        )?;
        ensure!(changed == 1, "对话不存在");
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute("DELETE FROM conversations WHERE id=?1", [id])?;
        Ok(())
    }
}

fn read_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    let roots: String = row.get(4)?;
    let root_ids = serde_json::from_str(&roots).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Conversation {
        id: row.get(0)?,
        title: row.get(1)?,
        updated_at: row.get(2)?,
        directory: read_directory(row)?,
        root_ids,
        has_older_messages: false,
        messages: vec![],
    })
}

fn read_directory(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<DirectoryScope>> {
    row.get::<_, Option<String>>(3)?
        .map(|value| {
            serde_json::from_str(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
        .map(Option::flatten)
}

fn clean_title(title: &str) -> String {
    let title = title.trim().chars().take(80).collect::<String>();
    if title.is_empty() {
        "新对话".into()
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_history_preserves_directory_scope_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let old = Connection::open(dir.path().join("conversations.sqlite")).unwrap();
        old.execute_batch("CREATE TABLE conversations(id TEXT PRIMARY KEY,title TEXT NOT NULL,updated_at TEXT NOT NULL);
            INSERT INTO conversations VALUES('existing','已有对话','2026-01-01T00:00:00Z');").unwrap();
        drop(old);
        let store = ConversationStore::open(dir.path()).unwrap();
        let conversation = store.get("existing").unwrap().unwrap();
        assert_eq!(conversation.title, "已有对话");
        assert!(conversation.directory.is_none());
        let scope = DirectoryScope {
            root_id: "library".into(),
            path: "研究/方案".into(),
            recursive: false,
        };
        let mut message = Message {
            id: "question".into(),
            role: "user".into(),
            content: "查找当前目录的资料".into(),
            reasoning: String::new(),
            sources: vec![],
            created_at: chrono::Utc::now().to_rfc3339(),
            interrupted: false,
        };
        store
            .append_with_directory("existing", &message, Some(&scope))
            .unwrap();
        drop(store);
        let store = ConversationStore::open(dir.path()).unwrap();
        let conversation = store.get("existing").unwrap().unwrap();
        assert_eq!(conversation.directory.as_ref().unwrap().path, scope.path);
        assert!(!conversation.directory.as_ref().unwrap().recursive);
        assert_eq!(
            store.list().unwrap()[0].directory.as_ref().unwrap().root_id,
            scope.root_id
        );
        assert_eq!(conversation.messages.len(), 1);
        message.id = "all-libraries".into();
        store
            .append_with_directory("existing", &message, None)
            .unwrap();
        assert!(store.get("existing").unwrap().unwrap().directory.is_none());
    }

    #[test]
    fn history_pages_preserve_scope_and_use_a_stable_message_cursor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConversationStore::open(dir.path())?;
        let chat = store.create("历史分页")?;
        let root_ids = vec!["library-a".to_string(), "library-b".to_string()];
        for index in 0..6 {
            let message = Message {
                id: format!("message-{index}"),
                role: "user".into(),
                content: format!("内容 {index}"),
                reasoning: String::new(),
                sources: vec![],
                created_at: chrono::Utc::now().to_rfc3339(),
                interrupted: false,
            };
            store.append_with_scope(&chat.id, &message, None, &root_ids)?;
        }
        drop(store);
        let store = ConversationStore::open(dir.path())?;
        let latest = store.get_page(&chat.id, 2, None)?.unwrap();
        assert_eq!(latest.root_ids, root_ids);
        assert!(latest.has_older_messages);
        assert_eq!(latest.messages[0].id, "message-4");
        let earlier = store
            .get_page(&chat.id, 4, Some(&latest.messages[0].id))?
            .unwrap();
        assert_eq!(earlier.messages.len(), 4);
        assert_eq!(earlier.messages[0].id, "message-0");
        assert_eq!(earlier.messages[3].id, "message-3");
        assert!(!earlier.has_older_messages);
        let oldest = store
            .get_page(&chat.id, 2, Some(&earlier.messages[0].id))?
            .unwrap();
        assert!(oldest.messages.is_empty());
        assert!(!oldest.has_older_messages);
        assert_eq!(store.get(&chat.id)?.unwrap().messages.len(), 6);
        assert_eq!(store.list_page("内容 3", 0, 1)?[0].id, chat.id);
        assert!(store.list_page("内容 3", 1, 1)?.is_empty());
        assert!(store.get_page(&chat.id, 2, Some("missing")).is_err());
        Ok(())
    }

    #[test]
    fn history_page_does_not_decode_the_older_message_sentinel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConversationStore::open(dir.path())?;
        let chat = store.create("历史分页")?;
        store.0.lock().unwrap_or_else(|e| e.into_inner()).execute(
            "INSERT INTO messages(id,conversation_id,body) VALUES(?1,?2,?3)",
            params!["older", chat.id, "{"],
        )?;
        let message = Message {
            id: "recent".into(),
            role: "user".into(),
            content: "最近的消息".into(),
            reasoning: String::new(),
            sources: vec![],
            created_at: chrono::Utc::now().to_rfc3339(),
            interrupted: false,
        };
        store.append(&chat.id, &message)?;
        let page = store.get_page(&chat.id, 1, None)?.unwrap();
        assert!(page.has_older_messages);
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].id, message.id);
        assert!(store.get_page(&chat.id, 1, Some(&message.id)).is_err());
        Ok(())
    }

    #[test]
    fn completion_runs_after_commit_and_before_history_is_visible() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConversationStore::open(dir.path())?;
        let chat = store.create("Question")?;
        let reader = Connection::open(dir.path().join("conversations.sqlite"))?;
        let message = Message {
            id: "answer".into(),
            role: "assistant".into(),
            content: "Answer".into(),
            reasoning: String::new(),
            sources: vec![],
            created_at: chrono::Utc::now().to_rfc3339(),
            interrupted: true,
        };
        let mut completed = false;
        store.append_with_completion(&chat.id, &message, || {
            assert!(matches!(
                store.0.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            let count: i64 = reader
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE id=?1",
                    [&message.id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
            completed = true;
        })?;
        assert!(completed);
        assert_eq!(store.get(&chat.id)?.unwrap().messages.len(), 1);
        assert!(
            store
                .append_with_completion(&chat.id, &message, || {
                    panic!("completion must not run after a failed transaction")
                })
                .is_err()
        );
        assert_eq!(store.get(&chat.id)?.unwrap().messages.len(), 1);
        Ok(())
    }

    #[test]
    fn recent_history_is_bounded_and_preserves_chronological_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConversationStore::open(dir.path()).unwrap();
        let chat = store.create("长期对话").unwrap();
        for index in 0..30 {
            store
                .append(
                    &chat.id,
                    &Message {
                        id: format!("message-{index}"),
                        role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                        content: index.to_string(),
                        reasoning: String::new(),
                        sources: vec![],
                        created_at: chrono::Utc::now().to_rfc3339(),
                        interrupted: false,
                    },
                )
                .unwrap();
        }
        let recent = store.get_recent(&chat.id, 20).unwrap().unwrap();
        assert_eq!(recent.messages.len(), 20);
        assert_eq!(recent.messages.first().unwrap().content, "10");
        assert_eq!(recent.messages.last().unwrap().content, "29");
        assert_eq!(store.get(&chat.id).unwrap().unwrap().messages.len(), 30);
        assert!(
            store
                .get_recent(&chat.id, 0)
                .unwrap()
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(store.get_recent("missing", 20).unwrap().is_none());
    }

    #[test]
    fn chat_history_excludes_details_not_used_in_model_requests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConversationStore::open(dir.path())?;
        let chat = store.create("模型上下文")?;
        let message = Message {
            id: "answer".into(),
            role: "assistant".into(),
            content: "回答内容".into(),
            reasoning: "思考内容".repeat(10_000),
            sources: vec![crate::types::SearchHit {
                text: "引用正文".repeat(10_000),
                ..Default::default()
            }],
            created_at: chrono::Utc::now().to_rfc3339(),
            interrupted: false,
        };
        store.append(&chat.id, &message)?;
        let history = store.get_for_chat(&chat.id, 20)?.unwrap();
        assert_eq!(history.messages[0].content, message.content);
        assert_eq!(history.messages[0].role, message.role);
        assert!(history.messages[0].reasoning.is_empty());
        assert!(history.messages[0].sources.is_empty());
        let full = store.get(&chat.id)?.unwrap();
        assert_eq!(full.messages[0].reasoning, message.reasoning);
        assert_eq!(full.messages[0].sources[0].text, message.sources[0].text);
        Ok(())
    }

    #[test]
    fn history_survives_restart_and_deletion_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConversationStore::open(dir.path()).unwrap();
        let chat = store.create("中文对话").unwrap();
        store
            .append(
                &chat.id,
                &Message {
                    id: "message".into(),
                    role: "assistant".into(),
                    content: "中文回答".into(),
                    reasoning: String::new(),
                    sources: vec![],
                    created_at: chrono::Utc::now().to_rfc3339(),
                    interrupted: true,
                },
            )
            .unwrap();
        drop(store);
        let store = ConversationStore::open(dir.path()).unwrap();
        let history = store.get(&chat.id).unwrap().unwrap();
        assert_eq!(history.messages[0].content, "中文回答");
        assert!(history.messages[0].interrupted);
        store.delete(&chat.id).unwrap();
        assert!(store.get(&chat.id).unwrap().is_none());
    }
}
