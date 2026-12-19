mod api;
mod config;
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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

    // Why：server 是常驻 HTTP 模式，不应继续要求 profile 和 --args 这些单次 CLI 参数。
    if cli_args.command.as_deref() == Some("server") {
        let address = config.server_addr();
        server::app_run(address, &config, config.cleanup_sweep_interval_minutes()).await;
        return Ok(());
    }
    if let Some(create_profile) = cli_args.create_profile.as_deref() {
        tools::dispatch_create_profile_command(&config, create_profile, cli_args.target.as_deref())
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

    // ==== 2. connect profile database for CLI commands
    let profile = cli_args.profile.as_deref().ok_or("缺少参数: --profile")?;
    let database_url = config
        .database_url(profile)
        .ok_or("未找到指定 profile")?;
    // What：CLI 复用单连接池，并将获取连接的等待上限设为 8 秒。
    // Why：短命 CLI 的并发召回应共用连接，避免额外跨洋建连。
    let pool_options = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(8));
    // What：CLI 初次建连失败后立即重试一次。
    // Why：重试限定在工具执行前，避免重放已经开始执行的写入命令。
    let profile_pool = match pool_options.clone().connect(database_url).await {
        Ok(pool) => pool,
        Err(_) => pool_options.connect(database_url).await?,
    };
    let result = run_profile_command(&config, &cli_args, profile, &profile_pool).await;
    // Why：退出前优雅关闭连接池并发送 Terminate，避免 PgBouncer/PG 因 client unexpected eof 销毁可复用热连接。
    profile_pool.close().await;
    result
}

// What：使用已建立的 profile 连接池执行 init、迁移准备或具体 CLI 工具请求。
// Why：把所有带连接池的早返回路径收口到独立函数，确保外层总能在进程退出前统一关闭连接池。
async fn run_profile_command(
    config: &config::Config,
    cli_args: &CliArgs,
    profile: &str,
    profile_pool: &sqlx::PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    if cli_args.command.as_deref() == Some("init") {
        tools::dispatch_init_command(profile_pool).await?;
        return Ok(());
    }
    if cli_args.command.as_deref() == Some("prepare-embedding-next") {
        let mut settings = config.embedding_settings().ok_or("请先配置 embedding 模型和 API")?;
        settings.dimension = cli_args.embedding_dimension.expect("准备命令已校验目标维度");
        tools::dispatch_prepare_embedding_next_command(
            profile_pool,
            &settings,
            cli_args.embedding_rpm.expect("准备命令已校验 RPM"),
            cli_args.embedding_tpm.expect("准备命令已校验 TPM"),
        )
        .await?;
        return Ok(());
    }

    // ==== 3. CLI: parse args json
    let args_json = cli_args.args_json.as_deref().ok_or("缺少参数: --args")?;
    let request_args = parse::parse_args_json(args_json)?;
    let embedding_settings = config.embedding_settings();
    let rerank_settings = config.rerank_settings();
    let api_base_url =
        config::local_api_base_url(config.client_base_url().unwrap_or(config.server_addr()))?;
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

    // ==== 4. 选择工具, 开始
    tools::dispatch_tool_request(&tool_context, request_args).await?;

    Ok(())
}
