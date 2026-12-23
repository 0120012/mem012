#[cfg(unix)]
mod unix_impl {
    use std::collections::HashMap;
    use std::fs::{File, OpenOptions, TryLockError};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::{Notify, RwLock};
    use tokio::task::JoinSet;

    use crate::config::{Config, EmbeddingSettings, RerankSettings};

    const DAEMON_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
    const DAEMON_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
    const DAEMON_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
    const DAEMON_PG_MAX_CONNECTIONS: u32 = 2;
    const DAEMON_PG_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
    const DAEMON_PG_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(8);
    const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_millis(80);
    const CLIENT_SPAWN_WAIT_BUDGET: Duration = Duration::from_millis(300);
    const CLIENT_SPAWN_POLL_INTERVAL: Duration = Duration::from_millis(15);
    // Why：须高于 daemon 内部最坏串行超时（embedding 2x10s+0.2s + rerank 15s = 35.2s），避免客户端提前超时并重跑。
    const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(45);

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
        owner_uid: u32,
        socket_path: PathBuf,
        lock_file: Mutex<Option<File>>,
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

        fn release_socket_and_lock(&self) {
            // What：先删除已绑定 socket，再释放独占文件锁。
            // Why：确保热重启时新 daemon 拿到锁后 socket 路径立即可用，且旧进程排空期间不会误删新 socket。
            if !self.socket_removed.swap(true, Ordering::AcqRel) {
                let _ = std::fs::remove_file(&self.socket_path);
            }
            if let Ok(mut guard) = self.lock_file.lock() {
                guard.take();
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

    fn current_euid() -> std::io::Result<u32> {
        // What：通过匿名 UnixSocket pair 的内核 peer_cred 获取当前进程有效 UID。
        // Why：不引入 libc 依赖也不触碰文件系统，跨 macOS/Linux 准确获取 euid。
        let (a, _b) = UnixStream::pair()?;
        Ok(a.peer_cred()?.uid())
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

    fn private_runtime_dir_from_env(
        xdg_runtime_dir: Option<std::ffi::OsString>,
        home: Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        if let Some(dir) = xdg_runtime_dir.filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir).join("mem012"));
        }
        home.filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join(".cache").join("mem012"))
    }

    pub(crate) fn daemon_socket_path(config_path: &Path) -> Option<PathBuf> {
        // What：优先在 XDG_RUNTIME_DIR 或 HOME 下按配置路径哈希生成用户私有 Unix Socket 路径。
        // Why：拒绝落入共享 /tmp 防多用户劫持，同时控制路径长度满足 macOS sun_path 104 字节上限。
        let base_dir = private_runtime_dir_from_env(
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::var_os("HOME"),
        )?;
        let canonical =
            std::fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
        let hash = format!(
            "{:x}",
            Sha256::digest(canonical.to_string_lossy().as_bytes())
        );
        Some(base_dir.join(format!("search-{}.sock", &hash[..16])))
    }

    fn ensure_secure_socket_dir(socket_path: &Path, expected_uid: u32) -> std::io::Result<()> {
        // What：创建并强校验 socket 父目录为当前用户独占的真实 0700 目录。
        // Why：防止多用户环境下符号链接或宽权限目录导致 socket 劫持或 bind-to-chmod 窗口越权访问。
        let parent = socket_path.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "socket 路径缺少父目录")
        })?;
        std::fs::create_dir_all(parent)?;
        let meta = std::fs::symlink_metadata(parent)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "daemon socket 目录不是安全目录",
            ));
        }
        if meta.uid() != expected_uid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "daemon socket 目录属主不匹配",
            ));
        }
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        let checked = std::fs::symlink_metadata(parent)?;
        if checked.mode() & 0o077 != 0 || checked.uid() != expected_uid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "daemon socket 目录权限校验失败",
            ));
        }
        Ok(())
    }

    pub(crate) async fn run_daemon(
        config: Config,
        config_path: &Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // What：以独占文件锁启动本机常驻搜索 daemon，通过 0600 Unix Socket 复用连接池、HTTP 客户端与缓存。
        // Why：消除并发启动删活 socket 竞态，并在退出前排空在途检索任务后再优雅关闭连接池。
        let owner_uid = current_euid()?;
        let socket_path = daemon_socket_path(config_path)
            .ok_or("未设置 XDG_RUNTIME_DIR 或 HOME，拒绝在共享目录启动 daemon")?;
        ensure_secure_socket_dir(&socket_path, owner_uid)?;

        let lock_path = socket_path.with_extension("lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }

        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }

        let listener = UnixListener::bind(&socket_path)?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;

        let fingerprint = runtime_fingerprint(config_path);
        let embedding_settings = config.embedding_settings();
        let rerank_settings = config.rerank_settings();
        let state = Arc::new(DaemonState {
            config,
            embedding_settings,
            rerank_settings,
            fingerprint,
            owner_uid,
            socket_path,
            lock_file: Mutex::new(Some(lock_file)),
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

        let mut active_tasks = JoinSet::new();
        loop {
            while active_tasks.try_join_next().is_some() {}
            tokio::select! {
                _ = state.shutdown.notified() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            state.touch();
                            let conn_state = Arc::clone(&state);
                            active_tasks.spawn(async move {
                                handle_connection(conn_state, stream).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        state.release_socket_and_lock();
        let _ = tokio::time::timeout(DAEMON_DRAIN_TIMEOUT, async {
            while active_tasks.join_next().await.is_some() {}
        })
        .await;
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
        let peer_ok = stream
            .peer_cred()
            .is_ok_and(|cred| cred.uid() == state.owner_uid);
        if !peer_ok {
            return;
        }
        let (reader, mut writer) = stream.into_split();
        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        let read_ok = tokio::time::timeout(CLIENT_IO_TIMEOUT, buf_reader.read_line(&mut line))
            .await
            .is_ok_and(|res| res.is_ok_and(|n| n > 0));
        if !read_ok {
            return;
        }
        let (response, trigger_shutdown) = match serde_json::from_str::<DaemonRequest>(line.trim())
        {
            Ok(req) => handle_request(&state, req).await,
            Err(error) => (
                DaemonResponse {
                    ok: false,
                    stale: false,
                    payload: None,
                    error: Some(format!("无效请求载荷: {error}")),
                },
                false,
            ),
        };
        if let Ok(mut encoded) = serde_json::to_string(&response) {
            encoded.push('\n');
            let _ =
                tokio::time::timeout(CLIENT_IO_TIMEOUT, writer.write_all(encoded.as_bytes())).await;
            let _ = writer.flush().await;
            let _ = writer.shutdown().await;
        }
        state.touch();
        // Why：必须等 stale 响应写入并 flush 后再唤醒主循环退出，避免客户端收到 0 字节 EOF 跳过重启。
        if trigger_shutdown {
            state.shutdown.notify_one();
        }
    }

    async fn handle_request(state: &DaemonState, req: DaemonRequest) -> (DaemonResponse, bool) {
        if req.fingerprint != state.fingerprint {
            // Why：先移除旧 socket 并释放文件锁再返回 stale，保证 CLI 拉起的新 daemon 无竞态绑定。
            state.release_socket_and_lock();
            return (
                DaemonResponse {
                    ok: false,
                    stale: true,
                    payload: None,
                    error: None,
                },
                true,
            );
        }
        if req.op != "search_memory" {
            return (
                DaemonResponse {
                    ok: false,
                    stale: false,
                    payload: None,
                    error: Some(format!("不支持的 daemon 操作: {}", req.op)),
                },
                false,
            );
        }
        let pool = match state.pool_for(&req.profile).await {
            Ok(pool) => pool,
            Err(error) => {
                return (
                    DaemonResponse {
                        ok: false,
                        stale: false,
                        payload: None,
                        error: Some(error),
                    },
                    false,
                );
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
        let response = match crate::tools::execute_search_memory(&context, &req.params).await {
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
        };
        (response, false)
    }

    fn spawn_background_daemon() -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        // Why：脱离调用方进程组（process_group(0)），避免父 shell 或 Agent runner 清理进程组时误杀共享 daemon。
        std::process::Command::new(exe)
            .arg("daemon")
            .process_group(0)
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
        // Why：无私有目录或任何通道故障均返回 Ok(None) 以静默降级至直连 CLI，确保 100% 可用。
        if std::env::var_os("MEM012_NO_DAEMON").is_some_and(|v| !v.is_empty() && v != "0") {
            return Ok(None);
        }
        let Some(socket_path) = daemon_socket_path(config_path) else {
            return Ok(None);
        };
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
        use super::{
            current_euid, daemon_socket_path, ensure_secure_socket_dir,
            private_runtime_dir_from_env, runtime_fingerprint,
        };
        use std::ffi::OsString;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        #[test]
        fn socket_path_isolates_configs_and_refuses_shared_tmp_without_env() {
            assert!(private_runtime_dir_from_env(None, None).is_none());
            assert_eq!(
                private_runtime_dir_from_env(Some(OsString::from("/run/user/1000")), None)
                    .unwrap()
                    .to_string_lossy(),
                "/run/user/1000/mem012"
            );
            let p1 = daemon_socket_path(Path::new("/tmp/mem012_a/config.toml")).unwrap();
            let p2 = daemon_socket_path(Path::new("/tmp/mem012_b/config.toml")).unwrap();
            assert_ne!(p1, p2);
            assert!(
                p1.to_string_lossy().len() < 100,
                "socket path too long: {}",
                p1.display()
            );
            assert!(p1.file_name().unwrap().to_string_lossy().ends_with(".sock"));
        }

        #[tokio::test(flavor = "current_thread")]
        async fn ensure_secure_socket_dir_enforces_0700_and_rejects_symlinks() {
            let uid = current_euid().unwrap();
            let base = std::env::temp_dir().join(format!(
                "mem012_sec_dir_test_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&base);
            let real_dir = base.join("real");
            let sock = real_dir.join("search.sock");
            ensure_secure_socket_dir(&sock, uid).unwrap();
            assert_eq!(
                std::fs::symlink_metadata(&real_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );

            let link_dir = base.join("link");
            std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
            assert!(ensure_secure_socket_dir(&link_dir.join("search.sock"), uid).is_err());
            let _ = std::fs::remove_dir_all(&base);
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
