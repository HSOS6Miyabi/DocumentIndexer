use crate::{
    core::{Engine, RootRegistration},
    types::AppConfig,
};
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
    Event(Vec<PathBuf>),
    Wake,
}

pub struct MonitorHandle {
    tx: SyncSender<Command>,
    scans: Arc<Mutex<HashSet<String>>>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl MonitorHandle {
    pub fn request_scan(&self, root_id: &str) -> Result<()> {
        self.scans
            .lock()
            .map_err(|_| anyhow!("索引任务队列不可用"))?
            .insert(root_id.into());
        match self.tx.try_send(Command::Wake) {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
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

struct WatchState {
    watcher: Option<notify::RecommendedWatcher>,
    registered: HashMap<PathBuf, RecursiveMode>,
    next_refresh: Instant,
}

pub fn spawn_monitor(engine: Arc<Engine>, config: Arc<RwLock<AppConfig>>) -> Result<MonitorHandle> {
    let (tx, rx) = mpsc::sync_channel::<Command>(512);
    let scans = Arc::new(Mutex::new(HashSet::<String>::new()));
    let worker_scans = scans.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let event_tx = tx.clone();
    let overflow = Arc::new(AtomicBool::new(false));
    let event_overflow = overflow.clone();
    let worker = thread::Builder::new()
        .name("document-indexer-watch".into())
        .spawn(move || {
            let watcher = notify::recommended_watcher(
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
            let mut watches = WatchState {
                watcher,
                registered: HashMap::new(),
                next_refresh: Instant::now(),
            };
            let mut pending = HashMap::<String, Pending>::new();
            let mut known = HashSet::<String>::new();
            let mut enabled = HashSet::<String>::new();
            let mut reachable = HashSet::<String>::new();
            let mut last_full = HashMap::<String, Instant>::new();
            let mut roots = Vec::new();
            while !worker_stop.load(Ordering::Acquire) {
                let settings = match config.read() {
                    Ok(value) => value.clone(),
                    Err(_) => break,
                };
                for command in rx.try_iter().take(64) {
                    handle_command(
                        command,
                        &engine,
                        &settings,
                        &roots,
                        &mut pending,
                        &mut watches,
                    );
                }
                let manual = {
                    let mut scans = worker_scans.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *scans)
                };
                let now = Instant::now();
                if !manual.is_empty() {
                    watches.next_refresh = now;
                    for id in manual {
                        enqueue(&mut pending, &id, None, true, Duration::ZERO);
                    }
                }
                let overflowed = overflow.swap(false, Ordering::AcqRel);
                if overflowed {
                    if let Some(watcher) = watches.watcher.as_mut() {
                        for path in watches.registered.keys() {
                            let _ = watcher.unwatch(path);
                        }
                    }
                    watches.registered.clear();
                    watches.next_refresh = now;
                }
                if now >= watches.next_refresh {
                    match engine.list_root_registrations() {
                        Ok(current) => roots = current,
                        Err(error) => {
                            engine.set_error(Some(format!("无法读取索引目录: {error:#}")))
                        }
                    }
                    let active: HashSet<String> = roots.iter().map(|r| r.id.clone()).collect();
                    pending.retain(|id, _| active.contains(id));
                    known.retain(|id| active.contains(id));
                    last_full.retain(|id, _| active.contains(id));
                    for root in &roots {
                        if known.insert(root.id.clone()) {
                            enqueue(&mut pending, &root.id, None, false, Duration::ZERO);
                        }
                    }
                    let mut desired = HashMap::<PathBuf, RecursiveMode>::new();
                    let mut current_enabled = HashSet::new();
                    let mut current_reachable = HashSet::new();
                    if settings.indexing.watch_enabled {
                        for root in roots.iter().filter(|r| r.watch) {
                            current_enabled.insert(root.id.clone());
                            let path = PathBuf::from(&root.path);
                            let available = path.is_dir();
                            if !enabled.contains(&root.id)
                                || available != reachable.contains(&root.id)
                            {
                                let force = last_full.contains_key(&root.id);
                                enqueue(&mut pending, &root.id, None, force, Duration::ZERO);
                            }
                            if available {
                                current_reachable.insert(root.id.clone());
                                desired.insert(path.clone(), RecursiveMode::Recursive);
                            }
                            if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                                desired
                                    .entry(parent.to_owned())
                                    .or_insert(RecursiveMode::NonRecursive);
                            }
                        }
                    }
                    enabled = current_enabled;
                    reachable = current_reachable;
                    if let Some(watcher) = watches.watcher.as_mut() {
                        let stale: Vec<PathBuf> = watches
                            .registered
                            .iter()
                            .filter(|(path, mode)| desired.get(*path) != Some(*mode))
                            .map(|(path, _)| path.clone())
                            .collect();
                        for path in stale {
                            let _ = watcher.unwatch(&path);
                            watches.registered.remove(&path);
                        }
                        for (path, mode) in desired {
                            if let std::collections::hash_map::Entry::Vacant(entry) =
                                watches.registered.entry(path.clone())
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
                    watches.next_refresh = Instant::now() + Duration::from_millis(500);
                }
                enqueue_periodic(&mut pending, &roots, &settings, &last_full, now, overflowed);
                engine.queue_depth.store(pending.len(), Ordering::Release);
                let now = Instant::now();
                let due = pending
                    .iter()
                    .filter(|(_, p)| p.due <= now)
                    .min_by_key(|(_, p)| p.due)
                    .map(|(id, _)| id.clone());
                if let Some(id) = due {
                    if let Some(job) = pending.remove(&id) {
                        let full = job.paths.is_none();
                        let force = job.force || !full;
                        let paths = job.paths.map(|paths| paths.into_iter().collect::<Vec<_>>());
                        let result = engine.scan_current(&id, &config, paths.as_deref(), force);
                        if full {
                            last_full.insert(id, Instant::now());
                        }
                        if let Err(error) = result {
                            engine.set_error(Some(format!("索引更新失败: {error:#}")));
                        }
                    }
                    continue;
                }
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(command) => handle_command(
                        command,
                        &engine,
                        &settings,
                        &roots,
                        &mut pending,
                        &mut watches,
                    ),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            engine.watcher_running.store(false, Ordering::Release);
            engine.queue_depth.store(0, Ordering::Release);
        })?;
    Ok(MonitorHandle {
        tx,
        scans,
        stop,
        thread: Mutex::new(Some(worker)),
    })
}

fn enqueue_periodic(
    pending: &mut HashMap<String, Pending>,
    roots: &[RootRegistration],
    settings: &AppConfig,
    last_full: &HashMap<String, Instant>,
    now: Instant,
    overflowed: bool,
) {
    let interval = Duration::from_secs(settings.indexing.poll_interval_secs.clamp(1, 86_400));
    if settings.indexing.watch_enabled {
        for root in roots.iter().filter(|r| r.watch) {
            if overflowed {
                if !pending
                    .get(&root.id)
                    .is_some_and(|job| job.paths.is_none() && job.force)
                {
                    enqueue(pending, &root.id, None, true, Duration::ZERO);
                }
                continue;
            }
            if pending.get(&root.id).is_some_and(|job| job.paths.is_none()) {
                continue;
            }
            if last_full
                .get(&root.id)
                .is_none_or(|finished| now.saturating_duration_since(*finished) >= interval)
            {
                enqueue(pending, &root.id, None, false, Duration::ZERO);
            }
        }
    }
}

fn handle_command(
    command: Command,
    engine: &Engine,
    settings: &AppConfig,
    roots: &[RootRegistration],
    pending: &mut HashMap<String, Pending>,
    watches: &mut WatchState,
) {
    match command {
        Command::Wake => watches.next_refresh = Instant::now(),
        Command::Event(paths) if settings.indexing.watch_enabled => {
            let delay = Duration::from_millis(settings.indexing.debounce_ms.clamp(50, 30_000));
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
                        if let Some(watcher) = watches.watcher.as_mut() {
                            let _ = watcher.unwatch(&root_path);
                        }
                        watches.registered.remove(&root_path);
                        watches.next_refresh = Instant::now();
                    }
                    enqueue(pending, &root.id, Some(relevant), false, delay);
                }
            }
        }
        Command::Event(_) => {}
    }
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
                job.force = true;
            }
        }
        (Some(existing), None) => {
            job.force |= !existing.is_empty();
            job.paths = None;
        }
        (None, Some(paths)) => job.force |= !paths.is_empty(),
        (None, None) => {}
    }
    job.force |= force;
    job.due = if job.force || job.paths.is_none() {
        job.due.min(now)
    } else {
        (now + delay).min(job.first + (delay * 2).max(Duration::from_secs(3)))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SearchRequest;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn manual_scans_are_coalesced_even_when_file_notifications_fill_the_channel() -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Command::Event(vec![]))?;
        let monitor = MonitorHandle {
            tx,
            scans: Arc::new(Mutex::new(HashSet::new())),
            stop: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(None),
        };
        for _ in 0..10 {
            monitor.request_scan("first")?;
            monitor.request_scan("second")?;
        }
        assert_eq!(
            *monitor.scans.lock().unwrap(),
            HashSet::from(["first".into(), "second".into()])
        );
        drop(rx);
        assert!(monitor.request_scan("first").is_err());
        Ok(())
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !condition() {
            assert!(Instant::now() < deadline, "监控更新未在限定时间内完成");
            thread::sleep(Duration::from_millis(40));
        }
    }

    #[test]
    fn event_merging_respects_configured_delay_and_bounds_continuous_events() {
        for milliseconds in [100, 750, 3_000, 10_000, 30_000] {
            let delay = Duration::from_millis(milliseconds);
            let mut pending = HashMap::new();
            enqueue(
                &mut pending,
                "library",
                Some(vec![PathBuf::from("file.txt")]),
                false,
                delay,
            );
            assert_eq!(pending["library"].due - pending["library"].first, delay);
            let limit = (delay * 2).max(Duration::from_secs(3));
            let first = Instant::now() - limit + Duration::from_millis(1);
            pending.get_mut("library").unwrap().first = first;
            enqueue(
                &mut pending,
                "library",
                Some(vec![PathBuf::from("another.txt")]),
                false,
                delay,
            );
            assert_eq!(pending["library"].due, first + limit);
        }
    }

    #[test]
    fn full_scans_preserve_pending_file_change_checks() {
        let paths = || Some(vec![PathBuf::from("notes.txt")]);
        let delay = Duration::from_millis(100);
        let mut pending = HashMap::new();
        enqueue(&mut pending, "library", paths(), false, delay);
        assert!(!pending["library"].force);
        enqueue(&mut pending, "library", None, false, Duration::ZERO);
        assert!(pending["library"].paths.is_none());
        assert!(pending["library"].force);

        pending.clear();
        enqueue(&mut pending, "library", None, false, Duration::ZERO);
        assert!(!pending["library"].force);
        enqueue(&mut pending, "library", paths(), false, delay);
        assert!(pending["library"].paths.is_none());
        assert!(pending["library"].force);

        pending.clear();
        let paths = (0..1025).map(|i| PathBuf::from(i.to_string())).collect();
        enqueue(&mut pending, "library", Some(paths), false, delay);
        assert!(pending["library"].paths.is_none());
        assert!(pending["library"].force);
    }

    #[test]
    fn polling_waits_after_completion_for_each_root() {
        let roots: Vec<_> = ["large", "small"]
            .into_iter()
            .map(|id| RootRegistration {
                id: id.into(),
                path: id.into(),
                watch: true,
            })
            .collect();
        let mut settings = AppConfig::default();
        settings.indexing.poll_interval_secs = 1;
        let now = Instant::now();
        let completed = HashMap::from([
            ("large".into(), now),
            ("small".into(), now - Duration::from_secs(2)),
        ]);
        let mut pending = HashMap::new();
        enqueue_periodic(&mut pending, &roots, &settings, &completed, now, false);
        assert!(!pending.contains_key("large"));
        assert!(pending.contains_key("small"));
        let scheduled = pending["small"].due;
        enqueue_periodic(&mut pending, &roots, &settings, &completed, now, false);
        assert_eq!(pending["small"].due, scheduled);
        pending.clear();
        enqueue_periodic(
            &mut pending,
            &roots,
            &settings,
            &completed,
            now + Duration::from_secs(1),
            false,
        );
        assert_eq!(pending.len(), 2);
        pending.clear();
        enqueue(&mut pending, "large", None, false, Duration::ZERO);
        enqueue_periodic(&mut pending, &roots, &settings, &completed, now, true);
        assert_eq!(pending.len(), 2);
        assert!(pending.values().all(|job| job.paths.is_none() && job.force));
        let scheduled = pending["large"].due;
        enqueue_periodic(&mut pending, &roots, &settings, &completed, now, true);
        assert_eq!(pending["large"].due, scheduled);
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

    #[test]
    fn resuming_monitoring_reconciles_changes_made_while_paused() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let file = folder.path().join("paused.md");
        fs::write(&file, "初始索引内容")?;
        let engine = Arc::new(Engine::open(data.path())?);
        let root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        let mut settings = AppConfig::default();
        settings.indexing.watch_enabled = false;
        settings.indexing.poll_interval_secs = 3600;
        let config = Arc::new(RwLock::new(settings));
        let monitor = spawn_monitor(engine.clone(), config.clone())?;
        wait_until(|| engine.list_roots().unwrap()[0].status == "ready");
        let modified = fs::metadata(&file)?.modified()?;
        let length = fs::metadata(&file)?.len();
        fs::write(&file, "数据库新资料")?;
        fs::OpenOptions::new()
            .write(true)
            .open(&file)?
            .set_modified(modified)?;
        assert_eq!(fs::metadata(&file)?.modified()?, modified);
        assert_eq!(fs::metadata(&file)?.len(), length);
        config.write().unwrap().indexing.watch_enabled = true;
        monitor.refresh();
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
        engine.set_root_watch(&root.id, false)?;
        monitor.refresh();
        wait_until(|| !engine.status().unwrap().watcher_running);
        fs::write(&file, "机器学习资料")?;
        fs::OpenOptions::new()
            .write(true)
            .open(&file)?
            .set_modified(modified)?;
        assert_eq!(fs::metadata(&file)?.modified()?, modified);
        assert_eq!(fs::metadata(&file)?.len(), length);
        engine.set_root_watch(&root.id, true)?;
        monitor.refresh();
        wait_until(|| {
            engine
                .keyword_search(
                    &SearchRequest {
                        query: "机器学习".into(),
                        ..Default::default()
                    },
                    10,
                )
                .unwrap()
                .len()
                == 1
        });
        drop(monitor);
        Ok(())
    }
}
