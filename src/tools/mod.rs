mod auth;
pub(crate) mod auth_file;
mod backup_memory;
pub(crate) mod cli_help;
pub(crate) mod create_memory;
mod create_profile;
mod delete_memory;
mod embedding_migration;
mod import_memory;
mod read_memory;
mod search_memory;
mod update_memory;

pub(crate) use create_memory::create as create_memory_for_api;
pub(crate) use search_memory::execute as execute_search_memory;

pub struct ToolContext<'a> {
    // Why：工具执行只操作当前 profile，连接池生命周期应由 main 持有。
    pub profile: &'a str,
    pub profile_pool: &'a sqlx::Pool<sqlx::Postgres>,
    pub search_default_limit: i32,
    pub category_index_list: &'a [String],
    pub api_base_url: &'a str,
    pub embedding_settings: Option<&'a crate::config::EmbeddingSettings>,
    pub embeddings_dimension: usize,
    pub rerank_settings: Option<&'a crate::config::RerankSettings>,
    pub reset_db: bool,
}

pub async fn dispatch_auth_command(
    api_base_url: &str,
    auth_token: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：分发顶层 `mem012 --auth` 命令。
    // Why：main 只处理 CLI 生命周期，具体 auth 命令仍归 tools 模块管理。
    auth::run(api_base_url, auth_token).await
}

pub async fn dispatch_create_profile_command(
    config: &crate::config::Config,
    profile: &str,
    target: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：分发顶层 `mem012 --create_profile` 命令。
    // Why：main 只保留入口编排，profile 创建的副作用集中在独立工具模块。
    create_profile::run(config, profile, target).await
}

pub async fn dispatch_prepare_embedding_next_command(
    pool: &sqlx::Pool<sqlx::Postgres>,
    settings: &crate::config::EmbeddingSettings,
    rpm: u32,
    tpm: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：分发下一代回填与切换，提交成功后输出当前表及生效参数。
    // Why：逐条生成成功不等于升级完成，只有查询验证及切换事务提交后才报告完成。
    embedding_migration::run(pool, settings, rpm, tpm).await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    println!(
        "{}",
        serde_json::json!({
            "state": "success",
            "tool": "prepare_embedding_next",
            "data": {
                "table": "memory_embeddings",
                "previous_table": "memory_embeddings_previous",
                "embedding_model": settings.model,
                "embedding_dimension": settings.dimension,
                "fallback_max_distance": settings.fallback_max_distance,
                "phase": "upgrade_complete"
            },
            "error": null
        })
    );
    Ok(())
}

pub async fn dispatch_init_command(
    pool: &sqlx::Pool<sqlx::Postgres>,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：读取当前 profile 中用于 CLI init 的记忆内容。
    // Why：init 空结果也必须显式标记成功，避免调用方把裸数组误判为异常响应。
    let rows = sqlx::query_as::<_, (String, String)>(
        r#"
        SELECT title_norm, content
        FROM memory_units
        WHERE category = 'init' AND status <> 'trashed'
        ORDER BY title_norm ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    let results = rows
        .into_iter()
        .map(|(title_norm, content)| serde_json::json!({ "title_norm": title_norm, "content": content }))
        .collect::<Vec<_>>();
    println!(
        "{}",
        serde_json::json!({
            "state": "success",
            "tool": "init",
            "data": {
                "memories": results
            },
            "error": null
        })
    );
    Ok(())
}

// What：在建立数据库连接前校验工具请求外壳及只读检索参数合法性。
// Why：坏参数或未知工具名应直接本地报错，避免白走一次跨洋数据库连接。
pub fn validate_tool_request(
    request_args: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let (tool, args) = parse_tool_envelope(request_args)?;
    if tool == "search_memory" {
        search_memory::validate_request_args(args)?;
    }
    Ok(())
}

fn parse_tool_envelope(
    request_args: &serde_json::Value,
) -> Result<(&str, &serde_json::Value), Box<dyn std::error::Error>> {
    // Why：工具层统一校验 canonical 外壳，具体工具只需要处理自己的 args。
    let request = request_args
        .as_object()
        .ok_or("工具请求必须是 JSON object")?;

    for key in request.keys() {
        if key != "tool" && key != "params" {
            return Err(format!("未知字段: {key}").into());
        }
    }

    let tool = request
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .ok_or("字段 tool 缺失或不是字符串")?;
    let args = request
        .get("params")
        .filter(|value| value.is_object())
        .ok_or("字段 params 缺失或不是 object")?;
    Ok((tool, args))
}

pub async fn dispatch_tool_request(
    context: &ToolContext<'_>,
    request_args: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let (tool, args) = parse_tool_envelope(&request_args)?;

    match tool {
        "backup_memory" => backup_memory::run(context, args).await,
        "create_memory" => create_memory::run(context, args).await,
        "delete_memory" => delete_memory::run(context, args).await,
        "import_memory" => import_memory::run(context, args).await,
        "read_memory" | "read_memory_hash" => read_memory::run(context, tool, args).await,
        // What：将聚合搜索请求交给搜索入口。
        // Why：query 与 terms 的统一校验由搜索入口负责，避免路由保留旧接口限制。
        "search_memory" => search_memory::run(context, args).await,
        "update_memory_replace"
        | "update_memory_patch_content"
        | "update_memory_append"
        | "update_memory_add_keywords"
        | "update_memory_remove_keywords" => update_memory::run(context, tool, args).await,
        _ => Err(format!("未知工具: {tool}").into()),
    }
}
