use crate::{
    providers::validate_model,
    types::{AppConfig, ModelConfig},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
};

const SAVED_HEADER: &str = "__SAVED_SECRET__";

#[derive(Debug)]
pub(crate) struct ConfigConflict;

impl std::fmt::Display for ConfigConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "设置已在其他页面更新，请重新读取设置后再保存")
    }
}

impl std::error::Error for ConfigConflict {}

pub struct ConfigStore {
    path: PathBuf,
    pub current: std::sync::Arc<RwLock<AppConfig>>,
    write_lock: Mutex<()>,
    embedding_updates: tokio::sync::watch::Sender<u64>,
}

impl ConfigStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        private_directory(data_dir)?;
        let path = data_dir.join("config.json");
        let mut config = if path.exists() {
            serde_json::from_slice(&fs::read(&path)?).context("配置文件格式无效")?
        } else {
            AppConfig::default()
        };
        validate(&config)?;
        config.revision = Some(uuid::Uuid::new_v4().to_string());
        let (embedding_updates, _) = tokio::sync::watch::channel(0);
        Ok(Self {
            path,
            current: std::sync::Arc::new(RwLock::new(config)),
            write_lock: Mutex::new(()),
            embedding_updates,
        })
    }

    pub fn get(&self) -> AppConfig {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn redacted(&self) -> AppConfig {
        redact(self.get())
    }

    pub fn embedding_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.embedding_updates.subscribe()
    }

    pub fn restart_embeddings(&self) {
        self.embedding_updates
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub fn save(&self, config: AppConfig) -> Result<AppConfig> {
        self.save_with_validation(config, |_, _| Ok(()))
            .map(|(saved, ())| saved)
    }

    pub(crate) fn save_with_validation<T>(
        &self,
        mut config: AppConfig,
        validate_change: impl FnOnce(&AppConfig, &AppConfig) -> Result<T>,
    ) -> Result<(AppConfig, T)> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| anyhow::anyhow!("配置锁不可用"))?;
        let old = self.get();
        if config.revision.is_some() && config.revision != old.revision {
            return Err(ConfigConflict.into());
        }
        for model in &mut config.models {
            if let Some(previous) = old.models.iter().find(|m| m.id == model.id) {
                if model.api_key.is_empty() && !model.clear_api_key {
                    model.api_key = previous.api_key.clone();
                }
                for (key, value) in &mut model.headers {
                    if value == SAVED_HEADER {
                        *value = previous
                            .headers
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(key))
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default();
                    }
                }
            }
            if model.clear_api_key {
                model.api_key.clear();
            }
            model.has_api_key = !model.api_key.is_empty();
            model.clear_api_key = false;
        }
        validate(&config)?;
        let change = validate_change(&old, &config)?;
        let embedding_changed = selected_embedding(&old) != selected_embedding(&config);
        config.revision = Some(uuid::Uuid::new_v4().to_string());
        atomic_write(&self.path, &serde_json::to_vec_pretty(&config)?)?;
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = config.clone();
        if embedding_changed {
            self.restart_embeddings();
        }
        Ok((redact(config), change))
    }
}

fn selected_embedding(config: &AppConfig) -> Option<&ModelConfig> {
    config.rag.embedding_model_id.as_ref().and_then(|id| {
        config
            .models
            .iter()
            .find(|model| model.id == *id && model.kind == "embedding")
    })
}

pub fn redact(mut config: AppConfig) -> AppConfig {
    for model in &mut config.models {
        model.has_api_key = !model.api_key.is_empty();
        model.api_key.clear();
        model.clear_api_key = false;
        for (name, value) in &mut model.headers {
            if sensitive_header(name) && !value.is_empty() {
                *value = SAVED_HEADER.into();
            }
        }
    }
    config
}

pub(crate) fn sensitive_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["authorization", "cookie", "key", "token", "secret"]
        .iter()
        .any(|part| name.contains(part))
}

pub fn validate(config: &AppConfig) -> Result<()> {
    ensure!(config.models.len() <= 100, "最多保存 100 个模型配置");
    let mut ids = HashSet::new();
    for model in &config.models {
        ensure!(
            !model.id.is_empty()
                && model.id.len() <= 100
                && model
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "模型 ID 只能包含英文字母、数字、连字符和下划线"
        );
        ensure!(ids.insert(&model.id), "模型 ID 重复：{}", model.id);
        ensure!(
            !model.name.trim().is_empty() && model.name.len() <= 200,
            "请填写模型名称"
        );
        validate_model(model)?;
    }
    for (id, kind) in [
        (&config.default_llm_id, "llm"),
        (&config.rag.embedding_model_id, "embedding"),
        (&config.rag.reranker_model_id, "reranker"),
    ] {
        if let Some(id) = id {
            ensure!(
                config.models.iter().any(|m| &m.id == id && m.kind == kind),
                "默认模型不存在或类型不匹配：{}",
                id
            );
        }
    }
    let rag = &config.rag;
    ensure!(
        ["keyword", "vector", "hybrid"].contains(&rag.default_mode.as_str()),
        "检索模式无效"
    );
    ensure!(
        (100..=16000).contains(&rag.chunk_size),
        "分段长度应在 100 至 16000 个字符之间"
    );
    ensure!(
        rag.chunk_overlap < rag.chunk_size,
        "重叠长度必须小于分段长度"
    );
    ensure!(
        (1..=50).contains(&rag.top_k),
        "返回结果数量应在 1 至 50 之间"
    );
    ensure!(
        (rag.top_k..=500).contains(&rag.candidate_k),
        "候选数量应不少于返回结果数量，且不超过 500"
    );
    ensure!(
        rag.vector_weight.is_finite() && (0.0..=1.0).contains(&rag.vector_weight),
        "向量权重应在 0 至 1 之间"
    );
    ensure!(
        rag.rrf_k.is_finite() && (1.0..=1000.0).contains(&rag.rrf_k),
        "RRF 参数应在 1 至 1000 之间"
    );
    ensure!(
        (1000..=200_000).contains(&rag.max_context_chars),
        "上下文长度应在 1000 至 200000 个字符之间"
    );
    ensure!(
        (5..=86400).contains(&config.indexing.poll_interval_secs),
        "目录核对间隔应在 5 至 86400 秒之间"
    );
    ensure!(
        (100..=30_000).contains(&config.indexing.debounce_ms),
        "防抖时间应在 100 至 30000 毫秒之间"
    );
    ensure!(
        (1..=512).contains(&config.indexing.max_file_size_mb),
        "文件大小限制应在 1 至 512 MiB 之间"
    );
    ensure!(
        config.indexing.exclude_patterns.len() <= 100,
        "最多配置 100 条排除规则"
    );
    crate::ocr::validate_config(&config.indexing.ocr)?;
    crate::vision::validate_config(config)?;
    for pattern in &config.indexing.exclude_patterns {
        ensure!(pattern.len() <= 500, "排除规则过长");
        if let Err(error) = globset::Glob::new(pattern) {
            bail!("排除规则无效：{error}");
        }
    }
    Ok(())
}

pub fn private_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ModelConfig;

    #[test]
    fn secrets_are_preserved_and_can_be_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::open(dir.path()).unwrap();
        let mut config = store.get();
        config.models.push(ModelConfig {
            id: "local".into(),
            name: "Local".into(),
            endpoint: "http://localhost:1234/v1/chat/completions".into(),
            model: "test".into(),
            api_key: "secret-value".into(),
            headers: [("X-Api-Key".into(), "header-secret".into())].into(),
            ..Default::default()
        });
        let redacted = store.save(config).unwrap();
        assert!(redacted.models[0].api_key.is_empty());
        assert!(redacted.models[0].has_api_key);
        assert_eq!(redacted.models[0].headers["X-Api-Key"], SAVED_HEADER);
        store.save(redacted).unwrap();
        assert_eq!(store.get().models[0].api_key, "secret-value");
        assert_eq!(store.get().models[0].headers["X-Api-Key"], "header-secret");
        let mut redacted = store.redacted();
        redacted.models[0].clear_api_key = true;
        store.save(redacted).unwrap();
        assert!(store.get().models[0].api_key.is_empty());
        assert!(
            ConfigStore::open(dir.path()).unwrap().get().models[0]
                .api_key
                .is_empty()
        );
    }

    #[test]
    fn change_validation_uses_the_current_configuration() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConfigStore::open(dir.path())?;
        let mut next = store.get();
        next.rag.chunk_size = 2000;
        store.save(next)?;
        let mut next = store.get();
        next.rag.chunk_size = 1000;
        let (saved, previous_size) = store.save_with_validation(next, |old, new| {
            assert_eq!(new.rag.chunk_size, 1000);
            Ok(old.rag.chunk_size)
        })?;
        assert_eq!(previous_size, 2000);
        assert_eq!(saved.rag.chunk_size, 1000);

        let mut next = store.get();
        next.rag.chunk_size = 3000;
        let rejected = store.save_with_validation(next, |_, _| {
            Err::<(), _>(anyhow::anyhow!("validation failed"))
        });
        assert!(rejected.is_err());
        assert_eq!(store.get().rag.chunk_size, 1000);
        assert_eq!(ConfigStore::open(dir.path())?.get().rag.chunk_size, 1000);
        Ok(())
    }

    #[test]
    fn stale_configuration_cannot_replace_a_concurrent_save() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ConfigStore::open(dir.path())?;
        let mut first = store.redacted();
        let mut stale = first.clone();
        first.rag.chunk_size = 2000;
        let saved = store.save(first)?;
        stale.rag.top_k = 12;
        let error = store.save(stale).unwrap_err();
        assert!(error.is::<ConfigConflict>());
        assert_eq!(store.get().rag.chunk_size, 2000);
        assert_eq!(store.get().revision, saved.revision);
        let mut fresh = store.redacted();
        fresh.rag.top_k = 12;
        let updated = store.save(fresh)?;
        assert_ne!(updated.revision, saved.revision);
        assert_eq!(updated.rag.chunk_size, 2000);
        assert_eq!(updated.rag.top_k, 12);
        Ok(())
    }

    #[test]
    fn invalid_config_does_not_replace_saved_values() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::open(dir.path()).unwrap();
        store.save(store.get()).unwrap();
        let mut invalid = store.get();
        invalid.rag.chunk_overlap = invalid.rag.chunk_size;
        assert!(store.save(invalid).is_err());
        assert_eq!(store.get().rag.chunk_overlap, 150);
    }
}
