const REFRESH_MEMORY_SEARCH_INDEX_SQL: &str = r#"
WITH source AS (
    SELECT
        u.uuid AS memory_uuid,
        u.status,
        u.title_norm AS title_text,
        COALESCE(u.summary, '') AS summary_text,
        COALESCE(
            (
                SELECT string_agg(k.keyword_norm, ' ' ORDER BY k.keyword_norm)
                FROM memory_keywords k
                WHERE k.memory_uuid = u.uuid
            ),
            ''
        ) AS keywords_text,
        u.content AS content_text,
        COALESCE(u.recall_when, '') AS recall_when_text
    FROM memory_units u
    WHERE u.uuid = $1::uuid
),
upserted AS (
    INSERT INTO memory_search_index (
        memory_uuid,
        status,
        title_text,
        summary_text,
        keywords_text,
        content_text,
        recall_when_text,
        all_text,
        indexed_at
    )
    SELECT
        memory_uuid,
        status,
        title_text,
        summary_text,
        keywords_text,
        content_text,
        recall_when_text,
        concat_ws(
            ' ',
            NULLIF(title_text, ''),
            NULLIF(summary_text, ''),
            NULLIF(keywords_text, ''),
            NULLIF(content_text, ''),
            NULLIF(recall_when_text, '')
        ),
        now()
    FROM source
    ON CONFLICT (memory_uuid) DO UPDATE SET
        status = EXCLUDED.status,
        title_text = EXCLUDED.title_text,
        summary_text = EXCLUDED.summary_text,
        keywords_text = EXCLUDED.keywords_text,
        content_text = EXCLUDED.content_text,
        recall_when_text = EXCLUDED.recall_when_text,
        all_text = EXCLUDED.all_text,
        indexed_at = EXCLUDED.indexed_at
    WHERE (
        memory_search_index.status,
        memory_search_index.title_text,
        memory_search_index.summary_text,
        memory_search_index.keywords_text,
        memory_search_index.content_text,
        memory_search_index.recall_when_text,
        memory_search_index.all_text
    ) IS DISTINCT FROM (
        EXCLUDED.status,
        EXCLUDED.title_text,
        EXCLUDED.summary_text,
        EXCLUDED.keywords_text,
        EXCLUDED.content_text,
        EXCLUDED.recall_when_text,
        EXCLUDED.all_text
    )
)
SELECT EXISTS(SELECT 1 FROM source)
"#;

pub(crate) async fn refresh_memory_search_index(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    memory_uuid: &str,
) -> Result<(), sqlx::Error> {
    // What：从当前工作态重建单条 memory_search_index，并在投影无变化时跳过重写。
    // Why：与主表和关键词在同一事务内同步且避免无变更刷新触发多张 GIN 索引写放大。
    let exists = sqlx::query_scalar::<_, bool>(REFRESH_MEMORY_SEARCH_INDEX_SQL)
        .bind(memory_uuid)
        .fetch_one(&mut **tx)
        .await?;
    if !exists {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}
