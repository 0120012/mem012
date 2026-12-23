mod api;
mod config;
mod daemon;
mod parse;
mod provider;
mod psql;
mod server;
pub(crate) mod tools;

use std::time::Duration;

const PROFILE_NAME_MAX_LEN: usize = 30;

struct CliArgs {
    command: Option<String>,
    profile: Option<String>,
    create_profile: Option<String>,
    target: Option<String>,
    embedding_dimension: Option<usize>,
    embedding_rpm: Option<u32>,
    embedding_tpm: Option<u32>,
    args_json: Option<String>,
    auth_token: Option<String>,
}

// What：同步解析参数与配置，再按运行模式选择多线程（server）或单线程（CLI）异步运行时。
// Why：短命 CLI 无需拉起全核线程池，参数或配置错误也能在创建运行时与跨洋建连前立即退出。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    if raw_args == ["--version"] || raw_args == ["-v"] {
        println!("mem012 {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let help_requested = tools::cli_help::agent_help_requested(&raw_args);

    // ==== 1. load config
    let config = match config::load_config("config.toml") {
        Ok(config) => config,
        Err(error) => {
            eprintln!("读取配置失败: {error}");
            return Err(error);
        }
    };
    if help_requested {
        tools::cli_help::print_agent_help(&config)?;
        return Ok(());
    }

    let cli_args = parse::parse_cli_args()?;

    // Why：server 是常驻 HTTP 模式，需要多线程运行时；daemon 只需 2 线程承载并发本地检索；短命 CLI 用单线程即可。
    if cli_args.command.as_deref() == Some("server") {
        let address = config.server_addr();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        runtime.block_on(server::app_run(
            address,
            &config,
            config.cleanup_sweep_interval_minutes(),
        ));
        return Ok(());
    }
    if cli_args.command.as_deref() == Some("daemon") {
        let config_path = config::config_path("config.toml");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        return runtime.block_on(daemon::run_daemon(config, &config_path));
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_cli_async(&config, &cli_args))
}

// What：在单线程运行时内执行非 server 的短命 CLI 命令。
// Why：把建连、工具调用和优雅关闭统一收口，与多线程 server 入口解耦。
async fn run_cli_async(
    config: &config::Config,
    cli_args: &CliArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(create_profile) = cli_args.create_profile.as_deref() {
        tools::dispatch_create_profile_command(config, create_profile, cli_args.target.as_deref())
            .await?;
        return Ok(());
    }
    if let Some(auth_token) = cli_args.auth_token.as_deref() {
        cli_args
            .profile
            .as_deref()
            .ok_or("缺少参数: --profile；--auth 需要指定 profile，例如 mem012 --profile maccodex --auth <auth_token>")?;
        let api_base_url =
            config::local_api_base_url(config.client_base_url().unwrap_or(config.server_addr()))?;
        tools::dispatch_auth_command(&api_base_url, auth_token).await?;
        return Ok(());
    }

    // ==== 2. validate command payload before opening database connection
    let profile = cli_args.profile.as_deref().ok_or("缺少参数: --profile")?;
    let database_url = config
        .database_url(profile)
        .ok_or("未找到指定 profile")?;
    let prepared_command = prepare_profile_command(config, cli_args)?;
    // What：search_memory 在建立直连数据库前优先复用本机 Unix Socket daemon。
    // Why：常驻热连接池与查询向量缓存可消除冷建连、单连串行和 close 往返；不可用时静默回退直连。
    if let PreparedProfileCommand::Tool {
        ref request_args, ..
    } = prepared_command
        && request_args.get("tool").and_then(serde_json::Value::as_str) == Some("search_memory")
        && let Some(params) = request_args.get("params")
    {
        let config_path = config::config_path("config.toml");
        if let Some(response) = daemon::try_search_memory(&config_path, profile, params).await? {
            println!("{response}");
            return Ok(());
        }
    }
    // What：CLI 复用单连接池、关闭借前探活，并将获取连接的等待上限设为 8 秒。
    // Why：短命 CLI 刚建连即刻执行，关闭 test_before_acquire 可省去每次查询前额外 1 次跨洋 PING RTT。
    let pool_options = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .acquire_timeout(Duration::from_secs(8));
    // What：CLI 初次建连失败后立即重试一次。
    // Why：重试限定在工具执行前，避免重放已经开始执行的写入命令。
    let profile_pool = match pool_options.clone().connect(database_url).await {
        Ok(pool) => pool,
        Err(_) => pool_options.connect(database_url).await?,
    };
    let result = run_profile_command(config, profile, &profile_pool, prepared_command).await;
    // Why：退出前优雅关闭连接池并发送 Terminate，避免 PgBouncer/PG 因 client unexpected eof 销毁可复用热连接。
    profile_pool.close().await;
    result
}

enum PreparedProfileCommand {
    Init,
    PrepareEmbeddingNext {
        settings: config::EmbeddingSettings,
        rpm: u32,
        tpm: u32,
    },
    Tool {
        request_args: serde_json::Value,
        api_base_url: String,
    },
}

// What：在建立数据库连接前校验 CLI 载荷与依赖配置，并归一化为待执行命令。
// Why：坏参数或缺失配置应立即本地失败，避免白走跨洋建连，同时不让只读工具被 server.addr 阻断。
fn prepare_profile_command(
    config: &config::Config,
    cli_args: &CliArgs,
) -> Result<PreparedProfileCommand, Box<dyn std::error::Error>> {
    if cli_args.command.as_deref() == Some("init") {
        return Ok(PreparedProfileCommand::Init);
    }
    if cli_args.command.as_deref() == Some("prepare-embedding-next") {
        let mut settings = config
            .embedding_settings()
            .ok_or("请先配置 embedding 模型和 API")?;
        settings.dimension = cli_args
            .embedding_dimension
            .expect("准备命令已校验目标维度");
        return Ok(PreparedProfileCommand::PrepareEmbeddingNext {
            settings,
            rpm: cli_args.embedding_rpm.expect("准备命令已校验 RPM"),
            tpm: cli_args.embedding_tpm.expect("准备命令已校验 TPM"),
        });
    }

    let args_json = cli_args.args_json.as_deref().ok_or("缺少参数: --args")?;
    let request_args = parse::parse_args_json(args_json)?;
    tools::validate_tool_request(&request_args)?;
    let tool = request_args.get("tool").and_then(serde_json::Value::as_str);
    let raw_api_addr = config.client_base_url().unwrap_or(config.server_addr());
    let api_base_url = if tool == Some("create_memory") {
        config::local_api_base_url(raw_api_addr)?
    } else {
        config::local_api_base_url(raw_api_addr).unwrap_or_default()
    };
    Ok(PreparedProfileCommand::Tool {
        request_args,
        api_base_url,
    })
}

// What：使用已建立的 profile 连接池执行预处理后的 init、迁移准备或工具请求。
// Why：把所有带连接池的早返回路径收口到独立函数，确保外层总能在进程退出前统一关闭连接池。
async fn run_profile_command(
    config: &config::Config,
    profile: &str,
    profile_pool: &sqlx::PgPool,
    command: PreparedProfileCommand,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        PreparedProfileCommand::Init => tools::dispatch_init_command(profile_pool).await,
        PreparedProfileCommand::PrepareEmbeddingNext { settings, rpm, tpm } => {
            tools::dispatch_prepare_embedding_next_command(profile_pool, &settings, rpm, tpm).await
        }
        PreparedProfileCommand::Tool {
            request_args,
            api_base_url,
        } => {
            let embedding_settings = config.embedding_settings();
            let rerank_settings = config.rerank_settings();
            let tool_context = tools::ToolContext {
                profile,
                profile_pool,
                search_default_limit: config.search_default_limit(),
                category_index_list: config.category_index_list(),
                api_base_url: api_base_url.as_str(),
                embedding_settings: embedding_settings.as_ref(),
                embeddings_dimension: config.embeddings_dimension(),
                rerank_settings: rerank_settings.as_ref(),
                reset_db: config.reset_db(),
            };
            tools::dispatch_tool_request(&tool_context, request_args).await
        }
    }
}
