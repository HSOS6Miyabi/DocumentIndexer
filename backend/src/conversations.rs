use crate::types::{Conversation, Message};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub struct ConversationStore(Mutex<Connection>);

impl ConversationStore {
    pub fn open(directory: &Path) -> Result<Self> {
        let connection = Connection::open(directory.join("conversations.sqlite"))?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY, title TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS messages(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE, body TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS messages_conversation ON messages(conversation_id,seq);")?;
        Ok(Self(Mutex::new(connection)))
    }

    pub fn create(&self, title: &str) -> Result<Conversation> {
        let conversation = Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            title: clean_title(title),
            updated_at: chrono::Utc::now().to_rfc3339(),
            messages: vec![],
        };
        self.0.lock().unwrap_or_else(|e| e.into_inner()).execute(
            "INSERT INTO conversations(id,title,updated_at) VALUES(?1,?2,?3)",
            params![conversation.id, conversation.title, conversation.updated_at],
        )?;
        Ok(conversation)
    }

    pub fn list(&self) -> Result<Vec<Conversation>> {
        let connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut statement = connection.prepare(
            "SELECT id,title,updated_at FROM conversations ORDER BY updated_at DESC LIMIT 500",
        )?;
        Ok(statement
            .query_map([], |row| {
                Ok(Conversation {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    updated_at: row.get(2)?,
                    messages: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get(&self, id: &str) -> Result<Option<Conversation>> {
        let connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut conversation = connection
            .query_row(
                "SELECT id,title,updated_at FROM conversations WHERE id=?1",
                [id],
                |row| {
                    Ok(Conversation {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        updated_at: row.get(2)?,
                        messages: vec![],
                    })
                },
            )
            .optional()?;
        if let Some(conversation) = &mut conversation {
            let mut statement = connection
                .prepare("SELECT body FROM messages WHERE conversation_id=?1 ORDER BY seq")?;
            for row in statement.query_map([id], |row| row.get::<_, String>(0))? {
                conversation
                    .messages
                    .push(serde_json::from_str(&row?).context("对话记录格式无效")?);
            }
        }
        Ok(conversation)
    }

    pub fn append(&self, id: &str, message: &Message) -> Result<()> {
        let mut connection = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO messages(id,conversation_id,body) VALUES(?1,?2,?3)",
            params![message.id, id, serde_json::to_string(message)?],
        )?;
        let changed = transaction.execute(
            "UPDATE conversations SET updated_at=?2 WHERE id=?1",
            params![id, chrono::Utc::now().to_rfc3339()],
        )?;
        ensure!(changed == 1, "对话不存在");
        transaction.commit()?;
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
