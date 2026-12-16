use crate::{
    app::{ApiResult, AppState, blocking},
    core::Engine,
    file_manager, file_metadata,
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    extract::{Path, State},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sproto::{
    Client, TlsMode,
    actions::list::{FileType, NodeInfo, ShareInfo},
    client::{Config, Credentials},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Component, Path as FsPath, PathBuf},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone, Deserialize)]
pub(crate) struct ConnectionInput {
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    username: Option<String>,
    password: Option<String>,
    session: Option<String>,
    restore_id: Option<String>,
    otp: Option<String>,
    #[serde(default)]
    insecure_tls: bool,
}

fn default_port() -> u16 {
    6690
}

impl ConnectionInput {
    fn credentials(&self) -> Result<Credentials> {
        match (&self.session, &self.restore_id) {
            (Some(session), Some(restore_id))
                if !session.trim().is_empty() && !restore_id.trim().is_empty() =>
            {
                Ok(Credentials::Session {
                    session: session.trim().to_owned(),
                    restore_id: restore_id.trim().to_owned(),
                })
            }
            (None, None) => {
                let username = self.username.as_deref().unwrap_or_default().trim();
                let password = self.password.as_deref().unwrap_or_default();
                ensure!(!username.is_empty(), "请输入 Synology 用户名");
                ensure!(!password.is_empty(), "请输入 Synology 密码");
                Ok(Credentials::Password {
                    username: username.to_owned(),
                    password: password.to_owned(),
                    otp: self.otp.clone().filter(|value| !value.trim().is_empty()),
                })
            }
            _ => bail!("会话凭据需要同时填写 session 和 restore_id"),
        }
    }

    fn stored(&self) -> Result<StoredCredentials> {
        match (&self.session, &self.restore_id) {
            (Some(session), Some(restore_id))
                if !session.trim().is_empty() && !restore_id.trim().is_empty() =>
            {
                Ok(StoredCredentials::Session {
                    session: session.trim().to_owned(),
                    restore_id: restore_id.trim().to_owned(),
                })
            }
            (None, None) => {
                let username = self.username.as_deref().unwrap_or_default().trim();
                let password = self.password.as_deref().unwrap_or_default();
                ensure!(!username.is_empty(), "请输入 Synology 用户名");
                ensure!(!password.is_empty(), "请输入 Synology 密码");
                Ok(StoredCredentials::Password {
                    username: username.to_owned(),
                    password: password.to_owned(),
                })
            }
            _ => bail!("会话凭据需要同时填写 session 和 restore_id"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredCredentials {
    Password { username: String, password: String },
    Session { session: String, restore_id: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct SourceConfig {
    id: String,
    name: String,
    host: String,
    port: u16,
    credentials: StoredCredentials,
    insecure_tls: bool,
    view_id: u64,
    share_name: String,
    remote_path: String,
    local_path: String,
    root_id: String,
    last_sync: Option<DateTime<Utc>>,
    #[serde(default)]
    requires_otp: bool,
}

#[derive(Serialize)]
pub(crate) struct SourceInfo {
    id: String,
    name: String,
    host: String,
    port: u16,
    share_name: String,
    view_id: u64,
    remote_path: String,
    local_path: String,
    root_id: String,
    last_sync: Option<DateTime<Utc>>,
    requires_otp: bool,
}

impl From<&SourceConfig> for SourceInfo {
    fn from(source: &SourceConfig) -> Self {
        Self {
            id: source.id.clone(),
            name: source.name.clone(),
            host: source.host.clone(),
            port: source.port,
            share_name: source.share_name.clone(),
            view_id: source.view_id,
            remote_path: source.remote_path.clone(),
            local_path: source.local_path.clone(),
            root_id: source.root_id.clone(),
            last_sync: source.last_sync,
            requires_otp: source.requires_otp,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct LocalClientConnection {
    id: String,
    host: String,
    port: u16,
    session: String,
    restore_id: String,
    insecure_tls: bool,
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn local_client_database_paths() -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        let local_app_data =
            std::env::var_os("LOCALAPPDATA").context("无法读取 Windows LOCALAPPDATA 环境变量")?;
        paths.push(
            PathBuf::from(local_app_data)
                .join("SynologyDrive")
                .join("data")
                .join("db")
                .join("sys.sqlite"),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").context("无法读取 HOME 环境变量")?;
        let home = PathBuf::from(home);
        paths.push(
            home.join("Library")
                .join("Application Support")
                .join("SynologyDrive")
                .join("data")
                .join("db")
                .join("sys.sqlite"),
        );
        paths.push(
            home.join(".SynologyDrive")
                .join("data")
                .join("db")
                .join("sys.sqlite"),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let home = std::env::var_os("HOME").context("无法读取 HOME 环境变量")?;
        paths.push(
            PathBuf::from(home)
                .join(".SynologyDrive")
                .join("data")
                .join("db")
                .join("sys.sqlite"),
        );
    }
    Ok(paths)
}

#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
fn read_connections_from_database(database: &FsPath) -> Result<Vec<LocalClientConnection>> {
    use rusqlite::{Connection, OpenFlags};

    let connection = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| {
        format!(
            "无法只读打开 Synology Drive Client 数据库：{}",
            database.display()
        )
    })?;
    let mut statement = connection
        .prepare(
            "SELECT rowid, session, restore_id,
                    COALESCE(NULLIF(server_ip,''), host_name),
                    server_port, ssl_allow_untrust
             FROM connection_table
             ORDER BY rowid",
        )
        .context("Synology Drive Client 数据库缺少兼容的 connection_table 表")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut connections = Vec::new();
    for row in rows {
        let (id, session, restore_id, host, port, insecure_tls) = row?;
        let Ok(port) = u16::try_from(port) else {
            continue;
        };
        if session.trim().is_empty()
            || restore_id.trim().is_empty()
            || host.trim().is_empty()
            || port == 0
        {
            continue;
        }
        connections.push(LocalClientConnection {
            id: id.to_string(),
            host: host.trim().to_owned(),
            port,
            session,
            restore_id,
            insecure_tls: insecure_tls != 0,
        });
    }
    ensure!(
        !connections.is_empty(),
        "Synology Drive Client 数据库中没有可复用的登录会话"
    );
    Ok(connections)
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn read_local_client_connections() -> Result<Vec<LocalClientConnection>> {
    let database = local_client_database_paths()?
        .into_iter()
        .find(|path| path.is_file())
        .context("未找到本机 Synology Drive Client 的 sys.sqlite")?;
    read_connections_from_database(&database)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn read_local_client_connections() -> Result<Vec<LocalClientConnection>> {
    bail!("自动读取 Synology Drive Client 会话目前支持 Windows、macOS 和 Linux")
}

#[derive(Serialize)]
pub(crate) struct ShareInfoResponse {
    view_id: u64,
    name: String,
    can_download: bool,
    can_sync: bool,
}

impl From<ShareInfo> for ShareInfoResponse {
    fn from(share: ShareInfo) -> Self {
        Self {
            view_id: share.view_id,
            name: share.name,
            can_download: share.can_download,
            can_sync: share.can_sync,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct AddSourceRequest {
    #[serde(flatten)]
    connection: ConnectionInput,
    view_id: u64,
    remote_path: String,
    local_path: String,
    name: String,
}

#[derive(Deserialize)]
pub(crate) struct SyncRequest {
    otp: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct SyncReport {
    source_id: String,
    downloaded: usize,
    skipped: usize,
    moved: usize,
    removed: usize,
    warnings: Vec<String>,
    completed_at: DateTime<Utc>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SyncEntry {
    file_id: String,
    hash: String,
    size: u64,
    mtime: u64,
    #[serde(default)]
    local_hash: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SyncManifest {
    #[serde(default)]
    entries: HashMap<String, SyncEntry>,
}

struct RemoteFile {
    relative_path: PathBuf,
    node: NodeInfo,
}

fn source_store_path(engine: &Engine) -> PathBuf {
    engine.data_directory().join("synology-sources.json")
}

fn manifest_path(engine: &Engine, source_id: &str) -> Result<PathBuf> {
    let source_id = Uuid::parse_str(source_id).context("Synology 资料库编号无效")?;
    Ok(engine
        .data_directory()
        .join("synology-manifests")
        .join(format!("{source_id}.json")))
}

fn read_sources(engine: &Engine) -> Result<Vec<SourceConfig>> {
    let path = source_store_path(engine);
    let sources: Vec<SourceConfig> = match File::open(path) {
        Ok(file) => serde_json::from_reader(file)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    for source in &sources {
        ensure!(
            Uuid::parse_str(&source.id).is_ok()
                && source.port > 0
                && !source.name.trim().is_empty()
                && FsPath::new(&source.local_path).is_absolute()
                && blake3::hash(source.local_path.as_bytes()).to_hex().as_str() == source.root_id,
            "Synology 资料库配置包含无效字段"
        );
    }
    Ok(sources)
}

fn write_json_atomic(path: &FsPath, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("配置文件没有上级目录")?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    let temporary_path = temporary.into_temp_path();
    if path.exists() {
        file_metadata::replace(path, &temporary_path)?;
    } else {
        fs::rename(&temporary_path, path)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn write_sources(engine: &Engine, sources: &[SourceConfig]) -> Result<()> {
    write_json_atomic(&source_store_path(engine), &sources)
}

fn read_manifest(engine: &Engine, source_id: &str) -> Result<SyncManifest> {
    let path = manifest_path(engine, source_id)?;
    match File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SyncManifest::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_manifest(engine: &Engine, source_id: &str, manifest: &SyncManifest) -> Result<()> {
    write_json_atomic(&manifest_path(engine, source_id)?, manifest)
}

async fn connect(
    host: String,
    port: u16,
    credentials: Credentials,
    insecure_tls: bool,
) -> Result<Client> {
    ensure!(
        !host.trim().is_empty()
            && !host.chars().any(char::is_control)
            && !host.contains(['/', '\\', '\0'])
            && port > 0,
        "Synology NAS 地址或端口无效"
    );
    let config = Config::builder()
        .host(host.trim().to_owned())
        .port(port)
        .tls(if insecure_tls {
            TlsMode::Insecure
        } else {
            TlsMode::Verified
        })
        .credentials(credentials)
        .build();
    Client::connect(config).await.map_err(anyhow::Error::from)
}

async fn connect_input(input: &ConnectionInput) -> Result<Client> {
    connect(
        input.host.clone(),
        input.port,
        input.credentials()?,
        input.insecure_tls,
    )
    .await
}

async fn connect_source(source: &SourceConfig, otp: Option<String>) -> Result<Client> {
    let credentials = match &source.credentials {
        StoredCredentials::Password { username, password } => Credentials::Password {
            username: username.clone(),
            password: password.clone(),
            otp: otp.filter(|value| !value.trim().is_empty()),
        },
        StoredCredentials::Session {
            session,
            restore_id,
        } => Credentials::Session {
            session: session.clone(),
            restore_id: restore_id.clone(),
        },
    };
    connect(
        source.host.clone(),
        source.port,
        credentials,
        source.insecure_tls,
    )
    .await
}

fn normalize_remote_path(path: &str) -> Result<String> {
    let mut parts = Vec::new();
    for part in path.trim().split('/') {
        if part.is_empty() {
            continue;
        }
        ensure!(
            !matches!(part, "." | "..")
                && !part.contains(['\\', '\0'])
                && !part.chars().any(char::is_control),
            "Synology 远程路径包含无效目录名称"
        );
        parts.push(part);
    }
    if parts.is_empty() {
        Ok("/".into())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

fn join_remote(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", parent.trim_end_matches('/'))
    }
}

fn relative_key(path: &FsPath) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                parts.push(
                    value
                        .to_str()
                        .context("Synology 文件名称需要使用有效的 Unicode 字符")?,
                );
            }
            _ => bail!("Synology 文件路径包含无效目录成分"),
        }
    }
    Ok(parts.join("/"))
}

fn safe_directory(root: &FsPath, relative: &FsPath) -> Result<PathBuf> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            bail!("Synology 文件路径包含无效目录成分");
        };
        file_manager::validate_name(
            name.to_str()
                .context("Synology 文件名称需要使用有效的 Unicode 字符")?,
        )?;
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "本地同步目录包含符号链接或非目录条目：{}",
                current.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(current)
}

fn directory_is_case_insensitive(root: &FsPath) -> Result<bool> {
    let name = format!(".document-indexer-case-probe-{}", Uuid::new_v4().simple());
    let original = root.join(&name);
    let alternate = root.join(name.to_ascii_uppercase());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&original)?;
    drop(file);
    let result = match fs::symlink_metadata(&alternate) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    };
    let cleanup = fs::remove_file(&original);
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error.into()),
    }
}

fn validate_remote_path_collisions<'a>(
    paths: impl IntoIterator<Item = &'a PathBuf>,
    case_insensitive: bool,
) -> Result<()> {
    let mut seen = HashMap::new();
    for path in paths {
        let key = relative_key(path)?;
        let comparison = if case_insensitive {
            key.to_lowercase()
        } else {
            key.clone()
        };
        if let Some(existing) = seen.insert(comparison, key.clone()) {
            bail!("本地文件系统无法区分远端路径“{existing}”和“{key}”");
        }
    }
    Ok(())
}

fn relative_from_key(key: &str) -> Result<PathBuf> {
    let mut relative = PathBuf::new();
    for component in key.split('/') {
        ensure!(!component.is_empty(), "历史同步清单包含无效路径");
        file_manager::validate_name(component)?;
        relative.push(component);
    }
    Ok(relative)
}

fn existing_file_path(root: &FsPath, relative: &FsPath) -> Result<Option<PathBuf>> {
    let mut current = root.to_path_buf();
    let parent = relative.parent().unwrap_or_else(|| FsPath::new(""));
    for component in parent.components() {
        let Component::Normal(name) = component else {
            bail!("Synology 同步清单包含无效目录成分");
        };
        file_manager::validate_name(
            name.to_str()
                .context("Synology 目录名称需要使用有效的 Unicode 字符")?,
        )?;
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "本地同步目录包含符号链接或非目录条目：{}",
                current.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let name = relative
        .file_name()
        .and_then(|value| value.to_str())
        .context("Synology 文件名称无效")?;
    file_manager::validate_name(name)?;
    current.push(name);
    match fs::symlink_metadata(&current) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "本地同步目标不是普通文件：{}",
                current.display()
            );
            Ok(Some(current))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn safe_file_path(root: &FsPath, relative: &FsPath) -> Result<PathBuf> {
    let parent = relative.parent().unwrap_or_else(|| FsPath::new(""));
    let directory = safe_directory(root, parent)?;
    let name = relative
        .file_name()
        .and_then(|value| value.to_str())
        .context("Synology 文件名称无效")?;
    file_manager::validate_name(name)?;
    let path = directory.join(name);
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        ensure!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "本地同步目标不是普通文件：{}",
            path.display()
        );
    }
    Ok(path)
}

fn ensure_download_output(path: &FsPath, expected_size: u64) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "Synology 下载结果不是普通文件"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && expected_size == 0 => {
            let empty = OpenOptions::new().write(true).create_new(true).open(path)?;
            empty.sync_all()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!("Synology 服务器没有返回文件内容")
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn hash_file(path: &FsPath) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(&mut file)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn cached_file_matches(path: &FsPath, entry: &SyncEntry) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != entry.size {
        return Ok(false);
    }
    if entry.local_hash.is_empty() {
        return Ok(false);
    }
    Ok(hash_file(path)? == entry.local_hash)
}

fn set_remote_modified(path: &FsPath, timestamp: u64) -> Result<()> {
    if timestamp == 0 {
        return Ok(());
    }
    let modified = UNIX_EPOCH + Duration::from_secs(timestamp);
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
        };
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Synology 缓存文件类型发生变化"
    );
    file.set_times(std::fs::FileTimes::new().set_modified(modified))?;
    Ok(())
}

fn is_case_only_rename(source: &FsPath, target: &FsPath) -> Result<bool> {
    let same_parent = match (source.parent(), target.parent()) {
        (Some(source_parent), Some(target_parent)) => {
            fs::canonicalize(source_parent)? == fs::canonicalize(target_parent)?
        }
        _ => false,
    };
    let names = source
        .file_name()
        .and_then(|value| value.to_str())
        .zip(target.file_name().and_then(|value| value.to_str()));
    let Some((source_name, target_name)) = names else {
        return Ok(false);
    };
    let same_name =
        source_name != target_name && source_name.to_lowercase() == target_name.to_lowercase();
    if !same_parent || !same_name || !target.exists() {
        return Ok(false);
    }
    let parent = target.parent().context("Synology 目标文件没有上级目录")?;
    let matching_entries = fs::read_dir(parent)?
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.to_lowercase() == source_name.to_lowercase())
        })
        .count();
    if matching_entries != 1 {
        return Ok(false);
    }
    Ok(same_file::is_same_file(source, target)?)
}

fn move_cached_file(source: &FsPath, target: &FsPath) -> Result<()> {
    let case_only_rename = is_case_only_rename(source, target)?;
    ensure!(
        !target.exists() || case_only_rename,
        "Synology 目标路径已存在：{}",
        target.display()
    );
    crate::file_history::relocate(source, target)?;
    if case_only_rename {
        let temporary =
            source.with_file_name(format!(".document-indexer-synology-{}", Uuid::new_v4()));
        if let Err(error) = fs::rename(source, &temporary) {
            crate::file_history::relocate(target, source)?;
            return Err(error.into());
        }
        if let Err(error) = fs::rename(&temporary, target) {
            let file_rollback = fs::rename(&temporary, source);
            let history_rollback = crate::file_history::relocate(target, source);
            if let Err(rollback) = file_rollback {
                return Err(anyhow::Error::from(error).context(format!("文件回滚失败：{rollback}")));
            }
            if let Err(rollback) = history_rollback {
                return Err(anyhow::Error::from(error)
                    .context(format!("历史版本目录回滚失败：{rollback:#}")));
            }
            return Err(error.into());
        }
        return Ok(());
    }
    if let Err(error) = fs::rename(source, target) {
        if let Err(rollback) = crate::file_history::relocate(target, source) {
            return Err(
                anyhow::Error::from(error).context(format!("历史版本目录回滚失败：{rollback:#}"))
            );
        }
        return Err(error.into());
    }
    Ok(())
}

async fn list_directory_nodes(
    client: &Client,
    view_id: u64,
    remote_path: &str,
) -> Result<Vec<NodeInfo>> {
    // list_sync_to_device returns the complete directory on an initial request.
    // Its cursor is a change-detection token, not a pagination token.
    let (nodes, _) = client
        .list_sync(view_id, remote_path, None)
        .await
        .map_err(anyhow::Error::from)?;
    ensure!(
        nodes.len() <= 1_000_000,
        "Synology 单个目录包含超过 100 万个条目"
    );
    Ok(nodes)
}

async fn validate_remote_directory(client: &Client, view_id: u64, remote_root: &str) -> Result<()> {
    let mut current = "/".to_owned();
    for component in remote_root
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
    {
        let nodes = list_directory_nodes(client, view_id, &current).await?;
        ensure!(
            nodes.iter().any(|node| {
                !node.is_removed && node.name == component && node.file_type == FileType::Dir
            }),
            "Synology 远程目录不存在或当前账号无权访问：{}",
            remote_root
        );
        current = join_remote(&current, component);
    }
    Ok(())
}

async fn collect_remote_files(
    client: &Client,
    view_id: u64,
    remote_root: &str,
) -> Result<(Vec<PathBuf>, Vec<RemoteFile>, Vec<String>)> {
    let mut directories = Vec::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut queue = VecDeque::from([(remote_root.to_owned(), PathBuf::new())]);
    let mut visited = HashSet::new();

    while let Some((remote_directory, relative_directory)) = queue.pop_front() {
        ensure!(
            visited.insert(remote_directory.clone()),
            "Synology 目录结构包含循环引用"
        );
        let nodes = list_directory_nodes(client, view_id, &remote_directory).await?;
        for node in nodes {
            if node.is_removed {
                continue;
            }
            file_manager::validate_name(&node.name)?;
            let relative_path = relative_directory.join(&node.name);
            match node.file_type {
                FileType::Dir => {
                    directories.push(relative_path.clone());
                    queue.push_back((join_remote(&remote_directory, &node.name), relative_path));
                }
                FileType::File => files.push(RemoteFile {
                    relative_path,
                    node,
                }),
                FileType::Symlink => {
                    warnings.push(format!("已跳过符号链接：{}", relative_key(&relative_path)?))
                }
            }
            ensure!(
                files.len() + directories.len() <= 1_000_000,
                "Synology 目录包含超过 100 万个条目"
            );
        }
    }
    Ok((directories, files, warnings))
}

async fn download_file(
    client: &Client,
    root: &FsPath,
    relative: &FsPath,
    node: &NodeInfo,
) -> Result<Option<String>> {
    let target = safe_file_path(root, relative)?;
    let parent = target.parent().context("本地同步文件没有上级目录")?;
    let temporary_directory = tempfile::Builder::new()
        .prefix(".document-indexer-synology-")
        .tempdir_in(parent)?;
    let temporary_path = temporary_directory.path().join("download");
    client
        .download(&node.file_id, &temporary_path)
        .await
        .map_err(anyhow::Error::from)?;
    ensure_download_output(&temporary_path, node.file_size)?;
    let downloaded = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&temporary_path)?;
    let metadata = downloaded.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() == node.file_size,
        "Synology 下载文件长度与服务器信息不一致：{}",
        relative.display()
    );
    downloaded.sync_all()?;

    if target.exists() {
        let original = OpenOptions::new().read(true).open(&target)?;
        crate::file_history::capture(&target).context("保存同步前的本地历史版本失败")?;
        file_metadata::prepare_replacement(&original, &downloaded)?;
        drop(original);
        drop(downloaded);
        file_metadata::replace(&target, &temporary_path)?;
    } else {
        drop(downloaded);
        fs::rename(&temporary_path, &target)?;
    }
    set_remote_modified(&target, node.mtime)?;
    let history_warning = crate::file_history::capture(&target).err().map(|error| {
        format!(
            "{}：无法保存同步后的历史版本：{error:#}",
            relative.display()
        )
    });
    Ok(history_warning)
}

fn validate_registered_root(engine: &Engine, source: &SourceConfig) -> Result<()> {
    let root = engine
        .list_roots()?
        .into_iter()
        .find(|root| root.id == source.root_id)
        .context("Synology 资料库对应的本地目录已被移除")?;
    ensure!(
        root.read_only && FsPath::new(&root.path) == FsPath::new(&source.local_path),
        "Synology 资料库配置与只读目录注册信息不一致"
    );
    Ok(())
}

async fn sync_tree(engine: &Engine, source: &SourceConfig, client: &Client) -> Result<SyncReport> {
    let configured_root = PathBuf::from(&source.local_path);
    let root_metadata =
        fs::symlink_metadata(&configured_root).context("Synology 本地缓存目录不可用")?;
    ensure!(
        root_metadata.is_dir() && !root_metadata.file_type().is_symlink(),
        "Synology 本地缓存路径必须是普通目录"
    );
    let root = fs::canonicalize(&configured_root)?;
    ensure!(
        root == configured_root,
        "Synology 本地缓存目录的实际路径已发生变化"
    );
    validate_registered_root(engine, source)?;

    let share = client
        .list_shares()
        .await
        .map_err(anyhow::Error::from)?
        .into_iter()
        .find(|share| share.view_id == source.view_id)
        .context("Synology 共享文件夹不存在或当前账号无权访问")?;
    ensure!(
        share.can_download && share.can_sync,
        "当前账号已失去同步此 Synology 共享文件夹的权限"
    );
    validate_remote_directory(client, source.view_id, &source.remote_path).await?;

    let case_insensitive = directory_is_case_insensitive(&root)?;
    let previous = read_manifest(engine, &source.id)?;
    let (directories, files, mut warnings) =
        collect_remote_files(client, source.view_id, &source.remote_path).await?;
    validate_remote_path_collisions(
        directories
            .iter()
            .chain(files.iter().map(|file| &file.relative_path)),
        case_insensitive,
    )?;
    for directory in &directories {
        safe_directory(&root, directory)?;
    }

    let mut current = HashMap::new();
    for remote in &files {
        ensure!(!remote.node.file_id.is_empty(), "Synology 文件缺少 file_id");
        let key = relative_key(&remote.relative_path)?;
        ensure!(
            !current.contains_key(&key),
            "Synology 目录中存在重复路径：{key}"
        );
        current.insert(
            key,
            SyncEntry {
                file_id: remote.node.file_id.clone(),
                hash: remote.node.hash.clone(),
                size: remote.node.file_size,
                mtime: remote.node.mtime,
                local_hash: String::new(),
            },
        );
    }

    let mut previous_by_id: HashMap<String, Option<String>> = HashMap::new();
    for (path, entry) in &previous.entries {
        if !entry.file_id.is_empty() {
            previous_by_id
                .entry(entry.file_id.clone())
                .and_modify(|existing| *existing = None)
                .or_insert_with(|| Some(path.clone()));
        }
    }

    let mut moved_old_paths = HashSet::new();
    let mut moved = 0usize;
    for remote in &files {
        let key = relative_key(&remote.relative_path)?;
        let target = safe_file_path(&root, &remote.relative_path)?;
        if let Some(Some(old_key)) = previous_by_id.get(&remote.node.file_id)
            && old_key != &key
            && let Some(old_path) = existing_file_path(&root, &relative_from_key(old_key)?)?
        {
            if !target.exists() {
                move_cached_file(&old_path, &target)?;
                moved_old_paths.insert(old_key.clone());
                moved += 1;
            } else if same_file::is_same_file(&old_path, &target)? {
                if is_case_only_rename(&old_path, &target)? {
                    move_cached_file(&old_path, &target)?;
                } else {
                    crate::file_history::relocate(&old_path, &target)?;
                }
                moved_old_paths.insert(old_key.clone());
                moved += 1;
            }
        }
    }

    let mut downloaded = 0usize;
    let mut skipped = 0usize;
    for remote in &files {
        let key = relative_key(&remote.relative_path)?;
        let target = safe_file_path(&root, &remote.relative_path)?;
        let previous_entry = previous.entries.get(&key).or_else(|| {
            previous_by_id
                .get(&remote.node.file_id)
                .and_then(Option::as_ref)
                .and_then(|old_key| previous.entries.get(old_key))
        });
        let unchanged = if let Some(entry) = previous_entry {
            let remote_content_unchanged = if !entry.hash.is_empty() && !remote.node.hash.is_empty()
            {
                entry.hash == remote.node.hash && entry.size == remote.node.file_size
            } else {
                entry.file_id == remote.node.file_id
                    && entry.size == remote.node.file_size
                    && entry.mtime == remote.node.mtime
            };
            remote_content_unchanged && cached_file_matches(&target, entry)?
        } else {
            false
        };
        if unchanged {
            set_remote_modified(&target, remote.node.mtime)?;
            current
                .get_mut(&key)
                .context("Synology 同步清单缺少当前文件")?
                .local_hash = previous_entry
                .context("Synology 上一轮同步清单缺少当前文件")?
                .local_hash
                .clone();
            skipped += 1;
            continue;
        }
        if let Some(warning) =
            download_file(client, &root, &remote.relative_path, &remote.node).await?
        {
            warnings.push(warning);
        }
        current
            .get_mut(&key)
            .context("Synology 同步清单缺少当前文件")?
            .local_hash = hash_file(&target)?;
        downloaded += 1;
    }

    let current_paths = current.keys().cloned().collect::<HashSet<_>>();
    let mut removed = 0usize;
    for (old_key, old_entry) in &previous.entries {
        if current_paths.contains(old_key) || moved_old_paths.contains(old_key) {
            continue;
        }
        let relative = relative_from_key(old_key)?;
        if let Some(old_path) = existing_file_path(&root, &relative)? {
            if cached_file_matches(&old_path, old_entry)? {
                fs::remove_file(&old_path)?;
                crate::file_history::discard(&old_path)?;
                removed += 1;
            } else {
                warnings.push(format!(
                    "远端文件已删除，但本地文件存在未同步修改，已保留：{old_key}"
                ));
            }
        } else {
            crate::file_history::discard(&root.join(relative))?;
        }
    }

    let manifest = SyncManifest { entries: current };
    write_manifest(engine, &source.id, &manifest)?;
    Ok(SyncReport {
        source_id: source.id.clone(),
        downloaded,
        skipped,
        moved,
        removed,
        warnings: std::mem::take(&mut warnings),
        completed_at: Utc::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_client_database_imports_all_valid_sessions_without_writing_to_database() -> Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let database = temporary.path().join("sys.sqlite");
        {
            let connection = rusqlite::Connection::open(&database)?;
            connection.execute_batch(
                "CREATE TABLE connection_table (
                    session TEXT NOT NULL,
                    restore_id TEXT NOT NULL,
                    server_ip TEXT,
                    host_name TEXT NOT NULL,
                    server_port INTEGER NOT NULL,
                    ssl_allow_untrust INTEGER NOT NULL
                );
                INSERT INTO connection_table VALUES
                    ('session-a', 'restore-a', '192.0.2.10', 'nas-a.example', 6690, 0),
                    ('session-b', 'restore-b', '', 'nas-b.example', 6691, 1);",
            )?;
        }

        let connections = read_connections_from_database(&database)?;
        assert_eq!(connections.len(), 2);
        assert_eq!(connections[0].host, "192.0.2.10");
        assert_eq!(connections[0].port, 6690);
        assert!(!connections[0].insecure_tls);
        assert_eq!(connections[1].host, "nas-b.example");
        assert_eq!(connections[1].port, 6691);
        assert!(connections[1].insecure_tls);

        let connection = rusqlite::Connection::open_with_flags(
            &database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let count: i64 =
            connection.query_row("SELECT COUNT(*) FROM connection_table", [], |row| {
                row.get(0)
            })?;
        assert_eq!(count, 2);
        Ok(())
    }

    #[test]
    fn remote_paths_are_normalized_and_reject_traversal() {
        assert_eq!(
            normalize_remote_path(" //Team//Research/ ").unwrap(),
            "/Team/Research"
        );
        assert_eq!(normalize_remote_path("/").unwrap(), "/");
        assert!(normalize_remote_path("/Team/../Secrets").is_err());
        assert!(normalize_remote_path("/Team\\Secrets").is_err());
    }

    #[test]
    fn remote_path_validation_detects_case_collisions_on_case_insensitive_filesystems() {
        let paths = [
            PathBuf::from("Research/Report.txt"),
            PathBuf::from("research/report.txt"),
        ];
        assert!(validate_remote_path_collisions(paths.iter(), true).is_err());
        assert!(validate_remote_path_collisions(paths.iter(), false).is_ok());
    }

    #[test]
    fn stored_relative_paths_reject_traversal_and_empty_components() {
        assert_eq!(
            relative_from_key("Research/notes.txt").unwrap(),
            PathBuf::from("Research").join("notes.txt")
        );
        assert!(relative_from_key("../outside.txt").is_err());
        assert!(relative_from_key("Research//notes.txt").is_err());
        assert!(relative_from_key("/outside.txt").is_err());
    }

    #[test]
    fn existing_cache_paths_reject_symlinked_parent_directories() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("cache");
        let outside = temporary.path().join("outside");
        fs::create_dir(&root)?;
        fs::create_dir(&outside)?;
        fs::write(outside.join("document.txt"), "outside")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("linked"))?;

        #[cfg(unix)]
        assert!(existing_file_path(&root, FsPath::new("linked/document.txt")).is_err());
        assert!(existing_file_path(&root, FsPath::new("missing/document.txt"))?.is_none());
        Ok(())
    }

    #[test]
    fn cached_file_validation_detects_content_changes_even_when_size_and_mtime_match() -> Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let path = temporary.path().join("document.txt");
        fs::write(&path, "original")?;
        let modified = fs::metadata(&path)?.modified()?;
        let entry = SyncEntry {
            file_id: "remote-id".into(),
            hash: "remote-hash".into(),
            size: 8,
            mtime: modified.duration_since(UNIX_EPOCH)?.as_secs(),
            local_hash: hash_file(&path)?,
        };
        assert!(cached_file_matches(&path, &entry)?);
        fs::write(&path, "modified")?;
        let changed = OpenOptions::new().write(true).open(&path)?;
        changed.set_times(std::fs::FileTimes::new().set_modified(modified))?;
        assert!(!cached_file_matches(&path, &entry)?);
        Ok(())
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    #[test]
    fn case_only_remote_renames_preserve_cached_file_history() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let source = temporary.path().join("Document.txt");
        let target = temporary.path().join("document.txt");
        fs::write(&source, "cached version")?;
        crate::file_history::capture(&source)?;
        if !target.exists() || !same_file::is_same_file(&source, &target)? {
            return Ok(());
        }
        move_cached_file(&source, &target)?;
        let names = fs::read_dir(temporary.path())?
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect::<Vec<_>>();
        assert!(names.iter().any(|name| name == "document.txt"));
        assert_eq!(crate::file_history::list(&target)?.len(), 1);
        Ok(())
    }

    #[test]
    fn empty_download_targets_are_created_when_the_server_sends_no_payload() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let empty = temporary.path().join("empty");
        ensure_download_output(&empty, 0)?;
        assert_eq!(fs::metadata(&empty)?.len(), 0);

        let missing = temporary.path().join("missing");
        assert!(ensure_download_output(&missing, 10).is_err());
        assert!(!missing.exists());
        Ok(())
    }
}

pub(crate) async fn local_connections(
    State(_state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<LocalClientConnection>>> {
    let connections = blocking(read_local_client_connections).await?;
    Ok(Json(connections))
}

pub(crate) async fn shares(
    State(_state): State<Arc<AppState>>,
    Json(request): Json<ConnectionInput>,
) -> ApiResult<Json<Vec<ShareInfoResponse>>> {
    let client = connect_input(&request).await?;
    let shares = client.list_shares().await.map_err(anyhow::Error::from)?;
    Ok(Json(shares.into_iter().map(Into::into).collect()))
}

pub(crate) async fn list_sources(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<SourceInfo>>> {
    Ok(Json(
        blocking(move || {
            Ok(read_sources(&state.engine)?
                .iter()
                .map(SourceInfo::from)
                .collect())
        })
        .await?,
    ))
}

pub(crate) async fn add_source(
    State(state): State<Arc<AppState>>,
    Json(request): Json<AddSourceRequest>,
) -> ApiResult<Json<SourceInfo>> {
    let _guard = state.synology_sync_lock.lock().await;
    let remote_path = normalize_remote_path(&request.remote_path)?;
    let credentials = request.connection.credentials()?;
    let stored_credentials = request.connection.stored()?;
    let requires_otp = matches!(&stored_credentials, StoredCredentials::Password { .. })
        && request
            .connection
            .otp
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty());
    let client = connect(
        request.connection.host.clone(),
        request.connection.port,
        credentials,
        request.connection.insecure_tls,
    )
    .await?;
    let shares = client.list_shares().await.map_err(anyhow::Error::from)?;
    let share = shares
        .into_iter()
        .find(|share| share.view_id == request.view_id)
        .context("Synology 共享文件夹不存在或当前账号无权访问")?;
    if !share.can_download || !share.can_sync {
        return Err(anyhow::anyhow!("当前账号没有同步此 Synology 共享文件夹的权限").into());
    }
    validate_remote_directory(&client, share.view_id, &remote_path).await?;

    let engine = state.engine.clone();
    let host = request.connection.host.trim().to_owned();
    let port = request.connection.port;
    let insecure_tls = request.connection.insecure_tls;
    let view_id = share.view_id;
    let share_name = share.name;
    let source_name = request.name.trim().to_owned();
    if source_name.is_empty() {
        return Err(anyhow::anyhow!("请输入资料库名称").into());
    }
    let source_name_for_root = source_name.clone();
    let local_path = request.local_path.clone();
    let root = blocking(move || {
        let path = PathBuf::from(&local_path);
        ensure!(path.is_absolute(), "本地缓存路径必须是绝对路径");
        fs::create_dir_all(&path)?;
        let path = fs::canonicalize(&path)?;
        ensure!(
            !path.starts_with(engine.data_directory()) && !file_manager::internal_path(&path),
            "Synology 缓存目录不能位于应用数据目录或程序临时目录中"
        );
        ensure!(
            fs::read_dir(&path)?.next().is_none(),
            "Synology 缓存目录必须为空"
        );
        for existing in engine.list_roots()? {
            let existing_path = PathBuf::from(existing.path);
            ensure!(
                !path.starts_with(&existing_path) && !existing_path.starts_with(&path),
                "Synology 缓存目录不能与现有资料库重叠"
            );
        }
        engine.add_read_only_root(
            path.to_str()
                .context("本地缓存路径需要使用有效的 Unicode 字符")?,
            Some(&source_name_for_root),
        )
    })
    .await?;

    let source = SourceConfig {
        id: Uuid::new_v4().to_string(),
        name: source_name,
        host,
        port,
        credentials: stored_credentials,
        insecure_tls,
        view_id,
        share_name,
        remote_path,
        local_path: root.path.clone(),
        root_id: root.id,
        last_sync: None,
        requires_otp,
    };
    let engine = state.engine.clone();
    let source_for_store = source.clone();
    if let Err(error) = blocking(move || {
        let mut sources = read_sources(&engine)?;
        sources.push(source_for_store);
        write_sources(&engine, &sources)
    })
    .await
    {
        let engine = state.engine.clone();
        let root_id = source.root_id.clone();
        let _ = blocking(move || engine.remove_root(&root_id)).await;
        return Err(error);
    }
    Ok(Json(SourceInfo::from(&source)))
}

pub(crate) async fn sync_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<SyncRequest>,
) -> ApiResult<Json<SyncReport>> {
    let _guard = state.synology_sync_lock.lock().await;
    let engine = state.engine.clone();
    let source = blocking(move || {
        read_sources(&engine)?
            .into_iter()
            .find(|source| source.id == id)
            .context("Synology 资料库不存在")
    })
    .await?;
    let client = connect_source(&source, request.otp).await?;
    let report = sync_tree(&state.engine, &source, &client).await?;
    let engine = state.engine.clone();
    let source_id = source.id.clone();
    let root_id = source.root_id.clone();
    let completed_at = report.completed_at;
    blocking(move || {
        let mut sources = read_sources(&engine)?;
        let stored = sources
            .iter_mut()
            .find(|item| item.id == source_id)
            .context("Synology 资料库配置已被移除")?;
        stored.last_sync = Some(completed_at);
        write_sources(&engine, &sources)
    })
    .await?;
    state.monitor.request_scan(&root_id)?;
    Ok(Json(report))
}

pub(crate) async fn delete_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<SourceInfo>> {
    let _guard = state.synology_sync_lock.lock().await;
    let engine = state.engine.clone();
    let removed = blocking(move || {
        let mut sources = read_sources(&engine)?;
        let index = sources
            .iter()
            .position(|source| source.id == id)
            .context("Synology 资料库不存在")?;
        let source = sources.remove(index);
        let original_sources = read_sources(&engine)?;
        let registered_root = engine
            .list_roots()?
            .into_iter()
            .find(|root| root.id == source.root_id);
        let remove_registered_root = registered_root.as_ref().is_some_and(|root| root.read_only);
        write_sources(&engine, &sources)?;
        if remove_registered_root && let Err(error) = engine.remove_root(&source.root_id) {
            if let Err(rollback) = write_sources(&engine, &original_sources) {
                return Err(error.context(format!("恢复 Synology 资料库配置失败：{rollback:#}")));
            }
            return Err(error);
        }
        let _ = fs::remove_file(manifest_path(&engine, &source.id)?);
        Ok(SourceInfo::from(&source))
    })
    .await?;
    Ok(Json(removed))
}

#[cfg(test)]
mod manifest_path_tests {
    use super::*;

    #[test]
    fn manifest_paths_reject_traversal_components() {
        assert!(relative_from_key("../outside.txt").is_err());
        assert!(relative_from_key("folder/../../outside.txt").is_err());
        assert!(relative_from_key("/absolute.txt").is_err());
        assert!(relative_from_key("folder\\\\outside.txt").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn manifest_file_lookup_refuses_symlinked_parent_directories() -> Result<()> {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("cache");
        let outside = temporary.path().join("outside");
        fs::create_dir(&root)?;
        fs::create_dir(&outside)?;
        fs::write(outside.join("secret.txt"), "private")?;
        symlink(&outside, root.join("linked"))?;

        assert!(existing_file_path(&root, FsPath::new("linked/secret.txt")).is_err());
        assert!(existing_file_path(&root, FsPath::new("missing/secret.txt"))?.is_none());
        Ok(())
    }

    #[test]
    fn manifest_file_lookup_accepts_only_regular_files() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        fs::write(root.join("document.txt"), "content")?;

        assert_eq!(
            existing_file_path(root, FsPath::new("document.txt"))?,
            Some(root.join("document.txt"))
        );
        assert!(existing_file_path(root, FsPath::new("missing.txt"))?.is_none());
        Ok(())
    }
}
