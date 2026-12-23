#[cfg(unix)]
mod unix_impl {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::{Notify, RwLock};

    use crate::config::{Config, EmbeddingSettings, RerankSettings};

    const DAEMON_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
    const DAEMON_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
    const DAEMON_PG_MAX_CONNECTIONS: u32 = 2;
    const DAEMON_PG_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
    const DAEMON_PG_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(8);
    const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_millis(80);
    const CLIENT_SPAWN_WAIT_BUDGET: Duration = Duration::from_millis(300);
    const CLIENT_SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(15);
    const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(30);

    #[derive(Serialize, Deserialize)]
    struct DaemonRequest {
        op: String,
        fingerprint: String,
        profile: String,
        params: serde_json::Value,
    }

    #[derive(Serialize, Deserialize)]
    struct DaemonResponse {
        ok: bool,
        #[serde(default)]
        stale: bool,
        #[serde(default)]
        payload: Option<serde_json::Value>,
        #[serde(default)]
        error: Option<String>,
    }

    struct DaemonState {
        config: Config,
        embedding_settings: Option<EmbeddingSettings>,
        rerank_settings: Option<RerankSettings>,
        fingerprint: String,
        socket_path: PathBuf,
        pools: RwLock<HashMap<String, sqlx::PgPool>>,
        started_at: Instant,
        last_activity_secs: AtomicU64,
        socket_removed: AtomicBool,
        shutdown: Notify,
    }

    impl DaemonState {
        fn touch(&self) {
            self.last_activity_secs
                .store(self.started_at.elapsed().as_secs(), Ordering::Relaxed);
        }

        fn remove_socket_once(&self) {
            if !self.socket_removed.swap(true, Ordering::AcqRel) {
                let _ = std::fs::remove_file(&self.socket_path);
            }
        }

        async fn pool_for(&self, profile: &str) -> Result<sqlx::PgPool, String> {
            if let Some(pool) = self.pools.read().await.get(profile).cloned() {
                return Ok(pool);
            }
            let database_url = self
                .config
                .database_url(profile)
                .ok_or_else(|| "未找到指定 profile".to_string())?;
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(DAEMON_PG_MAX_CONNECTIONS)
                .min_connections(0)
                .idle_timeout(DAEMON_PG_IDLE_TIMEOUT)
                .test_before_acquire(false)
                .acquire_timeout(DAEMON_PG_ACQUIRE_TIMEOUT)
                .connect_lazy(database_url)
                .map_err(|error| format!("初始化数据库连接池失败: {error}"))?;
            let mut guard = self.pools.write().await;
            Ok(guard.entry(profile.to_string()).or_insert(pool).clone())
        }

        async fn close_all_pools(&self) {
            let pools = {
                let mut guard = self.pools.write().await;
                std::mem::take(&mut *guard)
            };
            for (_, pool) in pools {
                pool.close().await;
            }
        }
    }

    fn file_stamp(path: &Path) -> String {
        let Ok(meta) = std::fs::metadata(path) else {
            return "missing".to_string();
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}:{mtime}", meta.len())
    }

    pub(crate) fn runtime_fingerprint(config_path: &Path) -> String {
        // What：组合包版本、可执行文件与配置文件元信息生成运行期指纹。
        // Why：重编译二进制或修改 config.toml 后自动淘汰旧 daemon，避免读取陈旧配置或代码。
        let exe_stamp = std::env::current_exe()
            .map(|p| file_stamp(&p))
            .unwrap_or_else(|_| "unknown".to_string());
        let cfg_stamp = file_stamp(config_path);
        format!("{}|{}|{}", env!("CARGO_PKG_VERSION"), exe_stamp, cfg_stamp)
    }

    pub(crate) fn daemon_socket_path(config_path: &Path) -> PathBuf {
        // What：按规范化配置文件路径哈希生成用户私有 Unix Socket 路径。
        // Why：隔离不同 config.toml 实例，并将路径长度控制在 macOS sun_path 104 字节限制内。
        let canonical = std::fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
        let hash = format!("{:x}", Sha256::digest(canonical.to_string_lossy().as_bytes()));
        let base_dir = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".cache").join("mem012"))
            .unwrap_or_else(|| std::env::temp_dir().join("mem012"));
        base_dir.join(format!("search-{}.sock", &hash[..16]))
    }

    fn ensure_socket_dir(socket_path: &Path) -> std::io::Result<()> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    pub(crate) async fn run_daemon(
        config: Config,
        config_path: &Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // What：启动本机常驻搜索 daemon，通过 0600 Unix Socket 复用热连接池、HTTP 客户端、分词器与向量缓存。
        // Why：消除短命 CLI 每次跨洋建连、单连接串行与退出 close 往返，空闲 30 分钟自动优雅退出。
        let socket_path = daemon_socket_path(config_path);
        ensure_socket_dir(&socket_path)?;
        let fingerprint = runtime_fingerprint(config_path);

        if socket_path.exists() {
            if tokio::time::timeout(CLIENT_CONNECT_TIMEOUT, UnixStream::connect(&socket_path))
                .await
                .is_ok_and(|res| res.is_ok())
            {
                return Ok(());
            }
            let _ = std::fs::remove_file(&socket_path);
        }

        let listener = match UnixListener::bind(&socket_path) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));

        let embedding_settings = config.embedding_settings();
        let rerank_settings = config.rerank_settings();
        let state = Arc::new(DaemonState {
            config,
            embedding_settings,
            rerank_settings,
            fingerprint,
            socket_path,
            pools: RwLock::new(HashMap::new()),
            started_at: Instant::now(),
            last_activity_secs: AtomicU64::new(0),
            socket_removed: AtomicBool::new(false),
            shutdown: Notify::new(),
        });

        let watchdog_state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(DAEMON_IDLE_CHECK_INTERVAL);
            loop {
                interval.tick().await;
                let now_secs = watchdog_state.started_at.elapsed().as_secs();
                let last_secs = watchdog_state.last_activity_secs.load(Ordering::Relaxed);
                if now_secs.saturating_sub(last_secs) >= DAEMON_IDLE_TIMEOUT.as_secs() {
                    watchdog_state.shutdown.notify_one();
                    break;
                }
            }
        });

        let signal_state = Arc::clone(&state);
        tokio::spawn(async move {
            let _ = wait_for_termination_signal().await;
            signal_state.shutdown.notify_one();
        });

        loop {
            tokio::select! {
                _ = state.shutdown.notified() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            state.touch();
                            let conn_state = Arc::clone(&state);
                            tokio::spawn(async move {
                                handle_connection(conn_state, stream).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        state.remove_socket_once();
        state.close_all_pools().await;
        Ok(())
    }

    async fn wait_for_termination_signal() -> std::io::Result<()> {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => Ok(()),
            _ = sigterm.recv() => Ok(()),
        }
    }

    async fn handle_connection(state: Arc<DaemonState>, stream: UnixStream) {
        let (reader, mut writer) = stream.into_split();
        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        let read_ok = tokio::time::timeout(CLIENT_IO_TIMEOUT, buf_reader.read_line(&mut line))
            .await
            .is_ok_and(|res| res.is_ok_and(|n| n > 0));
        if !read_ok {
            return;
        }
        let response = match serde_json::from_str::<DaemonRequest>(line.trim()) {
            Ok(req) => handle_request(&state, req).await,
            Err(error) => DaemonResponse {
                ok: false,
                stale: false,
                payload: None,
                error: Some(format!("无效请求载荷: {error}")),
            },
        };
        if let Ok(mut encoded) = serde_json::to_string(&response) {
            encoded.push('\n');
            let _ = tokio::time::timeout(CLIENT_IO_TIMEOUT, writer.write_all(encoded.as_bytes())).await;
            let _ = writer.shutdown().await;
        }
        state.touch();
    }

    async fn handle_request(state: &DaemonState, req: DaemonRequest) -> DaemonResponse {
        if req.fingerprint != state.fingerprint {
            // Why：先移除旧 socket 再返回 stale，保证 CLI 立即拉起的新 daemon 不会与旧进程发生路径竞争。
            state.remove_socket_once();
            state.shutdown.notify_one();
            return DaemonResponse {
                ok: false,
                stale: true,
                payload: None,
                error: None,
            };
        }
        if req.op != "search_memory" {
            return DaemonResponse {
                ok: false,
                stale: false,
                payload: None,
                error: Some(format!("不支持的 daemon 操作: {}", req.op)),
            };
        }
        let pool = match state.pool_for(&req.profile).await {
            Ok(pool) => pool,
            Err(error) => {
                return DaemonResponse {
                    ok: false,
                    stale: false,
                    payload: None,
                    error: Some(error),
                };
            }
        };
        let context = crate::tools::ToolContext {
            profile: &req.profile,
            profile_pool: &pool,
            search_default_limit: state.config.search_default_limit(),
            category_index_list: state.config.category_index_list(),
            api_base_url: "",
            embedding_settings: state.embedding_settings.as_ref(),
            embeddings_dimension: state.config.embeddings_dimension(),
            rerank_settings: state.rerank_settings.as_ref(),
            reset_db: state.config.reset_db(),
        };
        match crate::tools::execute_search_memory(&context, &req.params).await {
            Ok(payload) => DaemonResponse {
                ok: true,
                stale: false,
                payload: Some(payload),
                error: None,
            },
            Err(error) => DaemonResponse {
                ok: false,
                stale: false,
                payload: None,
                error: Some(error.to_string()),
            },
        }
    }

    fn spawn_background_daemon() -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        std::process::Command::new(exe)
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    async fn connect_or_spawn(socket_path: &Path) -> Option<UnixStream> {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(CLIENT_CONNECT_TIMEOUT, UnixStream::connect(socket_path)).await
        {
            return Some(stream);
        }
        if !spawn_background_daemon() {
            return None;
        }
        let deadline = Instant::now() + CLIENT_SPAWN_WAIT_BUDGET;
        while Instant::now() < deadline {
            tokio::time::sleep(CLIENT_SPAWN_POLL_INTERVAL).await;
            if let Ok(Ok(stream)) =
                tokio::time::timeout(CLIENT_CONNECT_TIMEOUT, UnixStream::connect(socket_path)).await
            {
                return Some(stream);
            }
        }
        None
    }

    async fn send_request(
        stream: UnixStream,
        request: &DaemonRequest,
    ) -> Option<DaemonResponse> {
        let mut encoded = serde_json::to_string(request).ok()?;
        encoded.push('\n');
        let (reader, mut writer) = stream.into_split();
        tokio::time::timeout(CLIENT_IO_TIMEOUT, writer.write_all(encoded.as_bytes()))
            .await
            .ok()?
            .ok()?;
        let _ = writer.shutdown().await;
        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        let bytes = tokio::time::timeout(CLIENT_IO_TIMEOUT, buf_reader.read_line(&mut line))
            .await
            .ok()?
            .ok()?;
        if bytes == 0 {
            return None;
        }
        serde_json::from_str::<DaemonResponse>(line.trim()).ok()
    }

    pub(crate) async fn try_search_memory(
        config_path: &Path,
        profile: &str,
        params: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>, Box<dyn std::error::Error>> {
        // What：优先通过本机 Unix Socket daemon 执行 search_memory，版本过期自动重启一次。
        // Why：任何通道故障返回 Ok(None) 以静默降级至直连 CLI，确保 100% 可用。
        if std::env::var_os("MEM012_NO_DAEMON").is_some_and(|v| !v.is_empty() && v != "0") {
            return Ok(None);
        }
        let socket_path = daemon_socket_path(config_path);
        let request = DaemonRequest {
            op: "search_memory".to_string(),
            fingerprint: runtime_fingerprint(config_path),
            profile: profile.to_string(),
            params: params.clone(),
        };

        for attempt in 0..2 {
            let Some(stream) = connect_or_spawn(&socket_path).await else {
                return Ok(None);
            };
            let Some(response) = send_request(stream, &request).await else {
                return Ok(None);
            };
            if response.ok {
                return Ok(response.payload);
            }
            if response.stale && attempt == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            if let Some(error) = response.error {
                return Err(error.into());
            }
            return Ok(None);
        }
        Ok(None)
    }

    #[cfg(test)]
    mod tests {
        use super::{daemon_socket_path, runtime_fingerprint};
        use std::path::Path;

        #[test]
        fn socket_path_isolates_configs_and_fits_unix_sun_path_limit() {
            let p1 = daemon_socket_path(Path::new("/tmp/mem012_a/config.toml"));
            let p2 = daemon_socket_path(Path::new("/tmp/mem012_b/config.toml"));
            assert_ne!(p1, p2);
            assert!(
                p1.to_string_lossy().len() < 100,
                "socket path too long: {}",
                p1.display()
            );
            assert!(p1.file_name().unwrap().to_string_lossy().ends_with(".sock"));
        }

        #[test]
        fn runtime_fingerprint_changes_when_config_changes() {
            let dir = std::env::temp_dir().join(format!(
                "mem012_fp_test_{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&dir);
            let cfg_a = dir.join("a.toml");
            let cfg_b = dir.join("b.toml");
            std::fs::write(&cfg_a, "a = 1").unwrap();
            std::fs::write(&cfg_b, "a = 12345").unwrap();
            assert_ne!(runtime_fingerprint(&cfg_a), runtime_fingerprint(&cfg_b));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(unix)]
pub(crate) use unix_impl::{run_daemon, try_search_memory};

#[cfg(not(unix))]
pub(crate) async fn run_daemon(
    _config: crate::config::Config,
    _config_path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("当前平台不支持本地 Unix Socket daemon".into())
}

#[cfg(not(unix))]
pub(crate) async fn try_search_memory(
    _config_path: &std::path::Path,
    _profile: &str,
    _params: &serde_json::Value,
) -> Result<Option<serde_json::Value>, Box<dyn std::error::Error>> {
    Ok(None)
}
