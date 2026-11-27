use crate::{core::Engine, types::AppConfig};
use anyhow::{Result, anyhow};
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

enum Command {
    Scan(String),
    Event(Vec<PathBuf>),
    Wake,
}

pub struct MonitorHandle {
    tx: SyncSender<Command>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl MonitorHandle {
    pub fn request_scan(&self, root_id: &str) -> Result<()> {
        match self.tx.try_send(Command::Scan(root_id.into())) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(anyhow!("索引任务队列已满，请稍后重试")),
            Err(TrySendError::Disconnected(_)) => Err(anyhow!("文件监控服务已停止")),
        }
    }

    pub fn refresh(&self) {
        let _ = self.tx.try_send(Command::Wake);
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.tx.try_send(Command::Wake);
        if let Ok(mut handle) = self.thread.lock()
            && let Some(handle) = handle.take()
        {
            let _ = handle.join();
        }
    }
}

struct Pending {
    paths: Option<HashSet<PathBuf>>,
    force: bool,
    first: Instant,
    due: Instant,
}

pub fn spawn_monitor(engine: Arc<Engine>, config: Arc<RwLock<AppConfig>>) -> Result<MonitorHandle> {
    let (tx, rx) = mpsc::sync_channel::<Command>(512);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let event_tx = tx.clone();
    let overflow = Arc::new(AtomicBool::new(false));
    let event_overflow = overflow.clone();
    let worker = thread::Builder::new()
        .name("document-indexer-watch".into())
        .spawn(move || {
            let mut watcher = notify::recommended_watcher(
                move |event: notify::Result<notify::Event>| match event {
                    Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                        if event.need_rescan() || event.paths.len() > 256 {
                            event_overflow.store(true, Ordering::Release);
                        }
                        if event_tx
                            .try_send(Command::Event(event.paths.into_iter().take(256).collect()))
                            .is_err()
                        {
                            event_overflow.store(true, Ordering::Release);
                        }
                    }
                    Err(_) => {
                        event_overflow.store(true, Ordering::Release);
                    }
                    _ => {}
                },
            )
            .ok();
            let mut registered = HashMap::<PathBuf, RecursiveMode>::new();
            let mut pending = HashMap::<String, Pending>::new();
            let mut known = HashSet::<String>::new();
            let mut roots = Vec::new();
            let mut next_refresh = Instant::now();
            let mut next_poll = Instant::now();
            while !worker_stop.load(Ordering::Acquire) {
                let settings = match config.read() {
                    Ok(value) => value.clone(),
                    Err(_) => break,
                };
                let now = Instant::now();
                if now >= next_refresh {
                    match engine.list_roots() {
                        Ok(current) => roots = current,
                        Err(error) => {
                            engine.set_error(Some(format!("无法读取索引目录: {error:#}")))
                        }
                    }
                    let active: HashSet<String> = roots.iter().map(|r| r.id.clone()).collect();
                    pending.retain(|id, _| active.contains(id));
                    known.retain(|id| active.contains(id));
                    for root in &roots {
                        if known.insert(root.id.clone()) {
                            enqueue(&mut pending, &root.id, None, false, Duration::ZERO);
                        }
                    }
                    let mut desired = HashMap::<PathBuf, RecursiveMode>::new();
                    if settings.indexing.watch_enabled {
                        for root in roots.iter().filter(|r| r.watch) {
                            let path = PathBuf::from(&root.path);
                            if path.is_dir() {
                                desired.insert(path.clone(), RecursiveMode::Recursive);
                            }
                            if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                                desired
                                    .entry(parent.to_owned())
                                    .or_insert(RecursiveMode::NonRecursive);
                            }
                        }
                    }
                    if let Some(watcher) = watcher.as_mut() {
                        let stale: Vec<PathBuf> = registered
                            .iter()
                            .filter(|(path, mode)| desired.get(*path) != Some(*mode))
                            .map(|(path, _)| path.clone())
                            .collect();
                        for path in stale {
                            let _ = watcher.unwatch(&path);
                            registered.remove(&path);
                        }
                        for (path, mode) in desired {
                            if let std::collections::hash_map::Entry::Vacant(entry) =
                                registered.entry(path.clone())
                            {
                                match watcher.watch(&path, mode) {
                                    Ok(()) => {
                                        entry.insert(mode);
                                    }
                                    Err(error) => engine.set_error(Some(format!(
                                        "{}: 无法启用文件通知，将定期检查目录。{error}",
                                        path.display()
                                    ))),
                                }
                            }
                        }
                    }
                    engine.watcher_running.store(
                        settings.indexing.watch_enabled && roots.iter().any(|r| r.watch),
                        Ordering::Release,
                    );
                    next_refresh = now + Duration::from_millis(500);
                }
                if now >= next_poll || overflow.swap(false, Ordering::AcqRel) {
                    if settings.indexing.watch_enabled {
                        for root in roots.iter().filter(|r| r.watch) {
                            enqueue(&mut pending, &root.id, None, false, Duration::ZERO);
                        }
                    }
                    next_poll = now
                        + Duration::from_secs(
                            settings.indexing.poll_interval_secs.clamp(1, 86_400),
                        );
                }
                engine.queue_depth.store(pending.len(), Ordering::Release);
                let due = pending
                    .iter()
                    .filter(|(_, p)| p.due <= now)
                    .min_by_key(|(_, p)| p.due)
                    .map(|(id, _)| id.clone());
                if let Some(id) = due {
                    if let Some(job) = pending.remove(&id) {
                        let result = match job.paths {
                            Some(paths) => engine.scan_paths(
                                &id,
                                &paths.into_iter().collect::<Vec<_>>(),
                                &settings,
                            ),
                            None if job.force => engine.scan(&id, &settings),
                            None => engine.reconcile(&id, &settings),
                        };
                        if let Err(error) = result {
                            engine.set_error(Some(format!("索引更新失败: {error:#}")));
                        }
                    }
                    continue;
                }
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Command::Scan(id)) => enqueue(&mut pending, &id, None, true, Duration::ZERO),
                    Ok(Command::Wake) => next_refresh = Instant::now(),
                    Ok(Command::Event(paths)) => {
                        if !settings.indexing.watch_enabled {
                            continue;
                        }
                        let delay =
                            Duration::from_millis(settings.indexing.debounce_ms.clamp(50, 10_000));
                        for root in roots.iter().filter(|r| r.watch) {
                            let root_path = PathBuf::from(&root.path);
                            let relevant: Vec<PathBuf> = paths
                                .iter()
                                .filter(|p| {
                                    !engine.is_data_path(p)
                                        && (p.starts_with(&root_path) || root_path.starts_with(p))
                                })
                                .map(|p| {
                                    if root_path.starts_with(p) {
                                        root_path.clone()
                                    } else {
                                        p.clone()
                                    }
                                })
                                .collect();
                            if !relevant.is_empty() {
                                if relevant.contains(&root_path) {
                                    if let Some(watcher) = watcher.as_mut() {
                                        let _ = watcher.unwatch(&root_path);
                                    }
                                    registered.remove(&root_path);
                                    next_refresh = Instant::now();
                                }
                                enqueue(&mut pending, &root.id, Some(relevant), false, delay);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            engine.watcher_running.store(false, Ordering::Release);
            engine.queue_depth.store(0, Ordering::Release);
        })?;
    Ok(MonitorHandle {
        tx,
        stop,
        thread: Mutex::new(Some(worker)),
    })
}

fn enqueue(
    pending: &mut HashMap<String, Pending>,
    id: &str,
    paths: Option<Vec<PathBuf>>,
    force: bool,
    delay: Duration,
) {
    let now = Instant::now();
    let job = pending.entry(id.into()).or_insert_with(|| Pending {
        paths: Some(HashSet::new()),
        force: false,
        first: now,
        due: now + delay,
    });
    match (&mut job.paths, paths) {
        (Some(existing), Some(paths)) => {
            existing.extend(paths);
            if existing.len() > 1024 {
                job.paths = None;
            }
        }
        (_, None) => job.paths = None,
        _ => {}
    }
    job.force |= force;
    job.due = if force {
        now
    } else {
        (now + delay).min(job.first + Duration::from_secs(3))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SearchRequest;
    use std::fs;
    use tempfile::TempDir;

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !condition() {
            assert!(Instant::now() < deadline, "监控更新未在限定时间内完成");
            thread::sleep(Duration::from_millis(40));
        }
    }

    #[test]
    fn native_changes_and_root_recreation() -> Result<()> {
        let data = TempDir::new()?;
        let parent = TempDir::new()?;
        let dir = parent.path().join("documents");
        fs::create_dir(&dir)?;
        let engine = Arc::new(Engine::open(data.path())?);
        let root = engine.add_root(dir.to_str().unwrap(), None, true)?;
        let mut settings = AppConfig::default();
        settings.indexing.debounce_ms = 80;
        settings.indexing.poll_interval_secs = 3600;
        let monitor = spawn_monitor(engine.clone(), Arc::new(RwLock::new(settings)))?;
        wait_until(|| engine.list_roots().unwrap()[0].status == "ready");
        fs::write(dir.join("notes.md"), "中文文件监听自动更新")?;
        wait_until(|| engine.status().unwrap().documents == 1);
        fs::write(dir.join("notes.md"), "数据库检索更新成功")?;
        wait_until(|| {
            engine
                .keyword_search(
                    &SearchRequest {
                        query: "数据库".into(),
                        ..Default::default()
                    },
                    10,
                )
                .unwrap()
                .len()
                == 1
        });
        fs::rename(dir.join("notes.md"), dir.join("renamed.md"))?;
        wait_until(|| {
            engine
                .keyword_search(
                    &SearchRequest {
                        query: "数据库".into(),
                        ..Default::default()
                    },
                    10,
                )
                .unwrap()
                .first()
                .is_some_and(|hit| hit.title == "renamed.md")
        });
        fs::remove_file(dir.join("renamed.md"))?;
        wait_until(|| engine.status().unwrap().documents == 0);
        fs::remove_dir(&dir)?;
        wait_until(|| engine.list_roots().unwrap()[0].status == "unavailable");
        fs::create_dir(&dir)?;
        fs::write(dir.join("restored.txt"), "恢复监控与索引")?;
        wait_until(|| {
            engine.status().unwrap().documents == 1
                && engine.list_roots().unwrap()[0].status == "ready"
        });
        engine.remove_root(&root.id)?;
        assert_eq!(engine.status()?.documents, 0);
        drop(monitor);
        Ok(())
    }
}
