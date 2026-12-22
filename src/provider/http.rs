use std::time::Duration;

pub(super) fn http_client(
    proxy: Option<&str>,
) -> Result<reqwest::Client, Box<dyn std::error::Error + Send + Sync>> {
    // Why：后台迁移/审批超时取 180s，让故障在 3 分钟内暴露，不再长时间占用 EMBED_GATE 名额。
    http_client_with_timeout(proxy, Duration::from_secs(180))
}

pub(super) fn http_client_with_timeout(
    proxy: Option<&str>,
    timeout: Duration,
) -> Result<reqwest::Client, Box<dyn std::error::Error + Send + Sync>> {
    // What：按规范化代理配置与超时档位缓存并共享 provider 的 HTTP client。
    // Why：相同配置复用连接池和 TLS 连接，同时让交互式检索与后台批处理超时相互隔离。
    static CLIENTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(Option<String>, Duration), reqwest::Client>>,
    > = std::sync::OnceLock::new();
    let key = (proxy.map(proxy_url), timeout);
    let mut clients = CLIENTS.get_or_init(Default::default).lock()
        .map_err(|_| "HTTP client 缓存锁已损坏")?;
    if let Some(client) = clients.get(&key) {
        return Ok(client.clone());
    }
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if let Some(proxy) = key.0.as_deref() {
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    }
    let client = builder.build()?;
    clients.insert(key, client.clone());
    Ok(client)
}

pub(super) fn provider_endpoint(
    api: &str,
    api_type: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    // What：把 provider base URL 和 endpoint 类型合成为最终请求地址。
    // Why：不同模型能力共享同一个 base URL，但 embedding/rerank endpoint 需要可配置，避免写死路径。
    let api = api.trim().trim_end_matches('/');
    if api == "local" {
        return Err("local provider executor 尚未接入".into());
    }
    let api_type = api_type.trim().trim_matches('/');
    if api_type.is_empty() || api.rsplit('/').next() == Some(api_type) {
        Ok(api.to_string())
    } else {
        Ok(format!("{api}/{api_type}"))
    }
}

fn proxy_url(proxy: &str) -> String {
    let proxy = proxy.trim();
    if proxy.contains("://") {
        proxy.to_string()
    } else {
        format!("http://{proxy}")
    }
}
