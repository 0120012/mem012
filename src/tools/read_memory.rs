// What：承载 read_memory 系列只读工具。
// Why：读取内容和读取 hash 都是只读边界，不能继续挂在 update_memory 写入模块里。
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadMemoryUuidArgs {
    memory_uuid: String,
}

pub async fn run(
    context: &super::ToolContext<'_>,
    tool: &str,
    args: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    match tool {
        "read_memory" => read_memory(context, args).await,
        "read_memory_hash" => read_memory_hash(context, args).await,
        _ => Err(format!("未知 read 工具: {tool}").into()),
    }
}

async fn read_memory(
    context: &super::ToolContext<'_>,
    args: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：读取一条记忆的主体与关键词工作态。
    // Why：read_memory 只需主体与关键词，使用精简快照避免额外查询 relations 和传输 trashed 正文。
    let read_args = ReadMemoryUuidArgs::deserialize(args)?;
    let memory_uuid = validate_memory_uuid(&read_args.memory_uuid)?;
    let state = load_read_snapshot(context, memory_uuid).await?;
    let memory = memory_object(&state)?;
    reject_trashed(memory, "read_memory")?;
    let response = read_memory_response(context.profile, &state)?;
    println!("{response}");
    Ok(())
}

async fn read_memory_hash(
    context: &super::ToolContext<'_>,
    args: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    // What：读取目标记忆当前字段 hash。
    // Why：hash 读取是所有 update 的前置步骤，独立在只读工具模块里避免写入入口承担读取职责。
    let read_args = ReadMemoryUuidArgs::deserialize(args)?;
    let memory_uuid = validate_memory_uuid(&read_args.memory_uuid)?;
    let state = load_memory_state(context, memory_uuid).await?;
    let memory = memory_object(&state)?;
    reject_trashed(memory, "read_memory_hash")?;

    let response = serde_json::json!({
        "state": "success",
        "tool": "read_memory_hash",
        "data": {
            "memory_uuid": memory_uuid,
            "title_norm": read_memory_text(memory, "title_norm")?,
            "revision": memory
                .get("revision")
                .and_then(serde_json::Value::as_i64)
                .ok_or("memory state 字段缺失或不是整数: revision")?,
            "hash": build_memory_hashes(&state)?,
        },
        "error": null,
        "profile": context.profile
    });
    println!("{response}");
    Ok(())
}

async fn load_read_snapshot(
    context: &super::ToolContext<'_>,
    memory_uuid: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    // What：直接获取池连接读取 read_memory 精简快照，不创建显式事务。
    // Why：单条 SELECT 已提供一致快照，同时保留底层错误链便于区分断连与未找到。
    let mut connection = context.profile_pool.acquire().await?;
    let state_text = crate::psql::read_memory_snapshot(&mut connection, memory_uuid)
        .await
        .map_err(|error| error as Box<dyn std::error::Error>)?;
    Ok(serde_json::from_str::<serde_json::Value>(&state_text)?)
}

async fn load_memory_state(
    context: &super::ToolContext<'_>,
    memory_uuid: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    // What：直接获取池连接读取完整工作态，不创建显式事务。
    // Why：read_memory_hash 的 state_hash 依赖含 relations 的完整快照，单条 SELECT 已保证一致性。
    let mut connection = context.profile_pool.acquire().await?;
    let state_text = crate::psql::memory_state(&mut connection, memory_uuid)
        .await
        .map_err(|error| error as Box<dyn std::error::Error>)?;
    Ok(serde_json::from_str::<serde_json::Value>(&state_text)?)
}

fn read_memory_response(
    profile: &str,
    state: &serde_json::Value,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Ok(serde_json::json!({
        "state": "success",
        "tool": "read_memory",
        "data": {
            "memory": state.get("memory").ok_or("memory state 缺少 memory")?,
            "keywords": state.get("keywords").ok_or("memory state 缺少 keywords")?,
        },
        "error": null,
        "profile": profile
    }))
}

fn memory_object(
    state: &serde_json::Value,
) -> Result<&serde_json::Map<String, serde_json::Value>, Box<dyn std::error::Error>> {
    state
        .get("memory")
        .and_then(serde_json::Value::as_object)
        .ok_or("memory state 缺少 memory".into())
}

fn reject_trashed(
    memory: &serde_json::Map<String, serde_json::Value>,
    tool: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if read_memory_text(memory, "status")? == "trashed" {
        return Err(format!("{tool} 不支持 trashed memory").into());
    }
    Ok(())
}

fn build_memory_hashes(
    state: &serde_json::Value,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    // Why：所有字段 hash 必须来自同一份稳定 state，避免 update 前置校验出现跨版本拼接。
    let memory = state.get("memory").ok_or("memory state 缺少 memory")?;
    Ok(serde_json::json!({
        "state_hash": sha256_json(state)?,
        "title_hash": sha256_json(&memory["title_norm"])?,
        "content_hash": sha256_json(&memory["content"])?,
        "summary_hash": sha256_json(&memory["summary"])?,
        "recall_when_hash": sha256_json(&memory["recall_when"])?,
        "category_hash": sha256_json(&memory["category"])?,
        "keywords_hash": sha256_json(&state["keywords"])?,
    }))
}

fn sha256_json(value: &serde_json::Value) -> Result<String, Box<dyn std::error::Error>> {
    // Why：hash 输入使用 JSON 表示，才能区分 null、空字符串、数组和普通字符串。
    let text = serde_json::to_string(value)?;
    Ok(format!("0x{:x}", Sha256::digest(text.as_bytes())))
}

fn read_memory_text<'a>(
    memory: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<&'a str, Box<dyn std::error::Error>> {
    // Why：read_memory_hash 是后续写入的信任基线，缺少核心字段必须立即失败。
    memory
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("memory state 字段缺失或不是字符串: {key}").into())
}

fn validate_memory_uuid(value: &str) -> Result<&str, Box<dyn std::error::Error>> {
    // What：规范化并校验 memory_uuid 是否为标准 36 字符 UUID。
    // Why：在访问数据库前拦截空值和非法 UUID，避免白耗跨洋往返并暴露底层语法报错。
    let value = value.trim();
    if value.is_empty() {
        return Err("memory_uuid 不能为空".into());
    }
    if !is_uuid_text(value) {
        return Err("memory_uuid 必须是合法 UUID".into());
    }
    Ok(value)
}

fn is_uuid_text(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{
        ReadMemoryUuidArgs, build_memory_hashes, memory_object, read_memory_response,
        reject_trashed, validate_memory_uuid,
    };
    use serde::Deserialize;

    #[test]
    fn validate_memory_uuid_accepts_standard_uuid_and_rejects_invalid_values() {
        assert_eq!(
            validate_memory_uuid("  e1b0c5e9-dffe-49f5-9ca1-a46cb67b627b  ").unwrap(),
            "e1b0c5e9-dffe-49f5-9ca1-a46cb67b627b"
        );
        for invalid in [
            "",
            "   ",
            "not-a-uuid",
            "e1b0c5e9dffe49f59ca1a46cb67b627b",
            "e1b0c5e9-dffe-49f5-9ca1-a46cb67b627z",
        ] {
            assert!(validate_memory_uuid(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn read_memory_args_rejects_unknown_fields() {
        let input = serde_json::json!({
            "memory_uuid": "e1b0c5e9-dffe-49f5-9ca1-a46cb67b627b",
            "extra": true
        });
        assert!(ReadMemoryUuidArgs::deserialize(&input).is_err());
    }

    #[test]
    fn reject_trashed_blocks_trashed_snapshot_without_full_fields() {
        let trashed = serde_json::json!({ "memory": { "status": "trashed" } });
        let memory = memory_object(&trashed).unwrap();
        assert!(reject_trashed(memory, "read_memory").is_err());
    }

    #[test]
    fn read_memory_response_exposes_only_memory_and_keywords() {
        let state = serde_json::json!({
            "memory": {
                "uuid": "e1b0c5e9-dffe-49f5-9ca1-a46cb67b627b",
                "title_norm": "demo",
                "content": "hello",
                "summary": null,
                "recall_when": null,
                "category": "ops",
                "status": "active"
            },
            "keywords": [{"keyword_norm": "k1", "weight": null}],
            "relations": [{"relation_uuid": "r1"}]
        });
        let response = read_memory_response("gemini", &state).unwrap();
        assert_eq!(response["state"], "success");
        assert_eq!(response["tool"], "read_memory");
        assert!(response["data"].get("relations").is_none());
        assert_eq!(response["data"]["memory"]["title_norm"], "demo");
        assert_eq!(response["data"]["keywords"][0]["keyword_norm"], "k1");

        let hashes = build_memory_hashes(&state).unwrap();
        assert!(hashes["state_hash"].as_str().unwrap().starts_with("0x"));
        assert!(hashes["content_hash"].as_str().unwrap().starts_with("0x"));
    }
}
