import { useState, useEffect, useCallback } from "react"
import { useLanguage, type Language, type Translate } from "@/lib/language"
import { useLocation } from "react-router-dom"
import { api, ApiError, type ChangeDetail, type ChangeItem, type TrashDetail, type TrashItem } from "@/api/client"
import { useAuth } from "@/auth/AuthContext"
import { Badge } from "@/components/ui/badge"
import { Skeleton } from "@/components/ui/skeleton"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { cn } from "@/lib/utils"
import { ChevronRight, ListChecks, Trash2 } from "lucide-react"

type ReviewItem = ChangeItem | TrashItem
type ReviewDetail = ChangeDetail | TrashDetail
type ReviewState = Record<string, unknown> | null

function formatDateTime(value: string, language: Language) {
  return new Date(value).toLocaleString(language)
}

function extractFields(state: ReviewState, t: Translate): Record<string, string> {
  if (!state) return {}
  const memory = state.memory
  if (!memory || typeof memory !== "object") return { [t("原始数据", "Raw data")]: JSON.stringify(state, null, 2) }
  const fields = memory as Record<string, unknown>
  const text = (key: string) => typeof fields[key] === "string" ? fields[key] as string : ""
  const json = (value: unknown) => JSON.stringify(value, null, 2)
  const keywords = (Array.isArray(state?.keywords) ? state.keywords : [])
    .map((i) => i && typeof i === "object" ? (i as Record<string, unknown>).keyword_norm : i)
    .filter((v): v is string => typeof v === "string" && v.trim() !== "")
    .join(", ")
  const result: Record<string, string> = {
    [t("分类", "Category")]: text("category"),
    [t("标题", "Title")]: text("title_norm"),
    [t("状态", "Status")]: text("status"),
    [t("版本", "Revision")]: fields.revision == null ? "" : String(fields.revision),
    [t("摘要", "Summary")]: text("summary"),
    [t("召回时机", "When to recall")]: text("recall_when"),
    [t("关键词", "Keywords")]: keywords,
    [t("内容", "Content")]: text("content"),
  }
  if (Array.isArray(state.relations)) result[t("关系", "Links")] = json(state.relations)

  const other = Object.fromEntries(
    Object.entries(state).filter(([key]) => !["memory", "keywords", "relations"].includes(key))
  )
  if (Object.keys(other).length > 0) result[t("其他数据", "Other data")] = json(other)

  return result
}

/** What：找出 before 和 after 的共同首尾，标记中间差异子串。 */
/** Why：在红绿分栏中精确高亮修改的字符，替代 Monaco 在窄空间下无法两栏的问题。 */
function diffParts(before: string, after: string): {
  prefix: string; oldMid: string; newMid: string; suffix: string;
} {
  let start = 0;
  while (start < before.length && start < after.length && before[start] === after[start]) start++;
  let endB = before.length - 1;
  let endA = after.length - 1;
  while (endB >= start && endA >= start && before[endB] === after[endA]) { endB--; endA--; }
  return {
    prefix: before.slice(0, start),
    oldMid: before.slice(start, endB + 1),
    newMid: after.slice(start, endA + 1),
    suffix: before.slice(endB + 1),
  };
}

function FieldDiff({ beforeState, afterState }: { beforeState: ReviewState; afterState: ReviewState }) {
  const { t } = useLanguage()
  const b = extractFields(beforeState, t)
  const a = extractFields(afterState, t)
  const changed = Object.keys({ ...b, ...a })
    .filter((k) => b[k] !== a[k])
    .map((k) => ({ field: k, before: b[k] ?? "—", after: a[k] ?? "—" }))

  return (
    <div className="flex flex-1 flex-col min-h-0">
      <div className="flex-1 min-h-0 overflow-auto space-y-2">
        {changed.length === 0 ? (
          <p className="text-xs text-muted-foreground">{t("无变更", "No changes")}</p>
        ) : (
          changed.map((e, i) => {
            /* What：按 memories 编辑框风格排版，Label + 左右双格。 */
            /* Why：短字段单行对比即可，长内容逐行 + 行号 + 字符高亮。 */
            const isLong = e.field === t("内容", "Content") || e.before.includes("\n") || e.after.includes("\n")
            return (
              <div key={i} className="grid gap-2">
                <div className="text-sm font-semibold">{e.field}</div>
                {isLong ? (
                  <FieldLines before={e.before} after={e.after} />
                ) : (
                  <FieldInline before={e.before} after={e.after} />
                )}
              </div>
            )
          })
        )}
      </div>
    </div>
  )
}

function FieldInline({ before, after }: { before: string; after: string }) {
  const dp = diffParts(before, after)
  return (
    <div className="grid grid-cols-2 gap-px text-sm rounded-sm overflow-hidden border">
      <div className="bg-red-50 dark:bg-red-950/30 px-3 py-2 line-through text-muted-foreground break-all">
        {dp.prefix}<mark className="bg-red-200 dark:bg-red-800/40 text-red-800 dark:text-red-200 rounded-sm px-0.5">{dp.oldMid}</mark>{dp.suffix}
      </div>
      <div className="bg-green-50 dark:bg-green-950/30 px-3 py-2 break-all">
        {dp.prefix}<mark className="bg-green-200 dark:bg-green-800/40 text-green-800 dark:text-green-200 rounded-sm px-0.5">{dp.newMid}</mark>{dp.suffix}
      </div>
    </div>
  )
}

function FieldLines({ before, after }: { before: string; after: string }) {
  const beforeLines = before.split("\n")
  const afterLines = after.split("\n")
  const maxLen = Math.max(beforeLines.length, afterLines.length)
  const rows = Array.from({ length: maxLen }, (_, li) => {
    const bl = beforeLines[li] ?? ""
    const al = afterLines[li] ?? ""
    const same = bl === al
    const dp = same ? null : diffParts(bl, al)
    return { li, bl, al, same, dp }
  })
  return (
    <div className="grid grid-cols-2 gap-px text-sm font-mono leading-5 rounded-sm overflow-hidden border">
      <div className="bg-red-50 dark:bg-red-950/30">
        {rows.map((r) => (
          <div key={r.li} className={cn("flex", r.same && "line-through text-muted-foreground")}>
            <span className="w-8 shrink-0 text-right pr-2 text-muted-foreground/40 select-none">{r.li + 1}</span>
            <span className="flex-1 pr-2 whitespace-pre-wrap break-all">
              {r.dp ? <><span className="text-muted-foreground">{r.dp.prefix}</span><mark className="bg-red-200 dark:bg-red-800/40 text-red-800 dark:text-red-200">{r.dp.oldMid}</mark><span className="text-muted-foreground">{r.dp.suffix}</span></> : r.bl}
            </span>
          </div>
        ))}
      </div>
      <div className="bg-green-50 dark:bg-green-950/30">
        {rows.map((r) => (
          <div key={r.li} className="flex">
            <span className="w-8 shrink-0 text-right pr-2 text-muted-foreground/40 select-none">{r.li + 1}</span>
            <span className="flex-1 pr-2 whitespace-pre-wrap break-all">
              {r.dp ? <><span>{r.dp.prefix}</span><mark className="bg-green-200 dark:bg-green-800/40 text-green-800 dark:text-green-200">{r.dp.newMid}</mark><span>{r.dp.suffix}</span></> : r.al}
            </span>
          </div>
        ))}
      </div>
    </div>
  )
}

export function ChangesPage() {
  const { language, t } = useLanguage()
  const actionLabel: Record<string, string> = {
    create: t("新增", "Create"),
    update: t("更新", "Update"),
    delete: t("删除", "Delete"),
    restore: t("恢复", "Restore"),
  }
  const { activeProject } = useAuth()
  const location = useLocation()
  const [changes, setChanges] = useState<ReviewItem[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState("")
  const [expandedUuid, setExpandedUuid] = useState<string | null>(null)
  const [detail, setDetail] = useState<ReviewDetail | null>(null)
  const [detailLoading, setDetailLoading] = useState(false)
  const [actionLoading, setActionLoading] = useState(false)
  const [previousUuid, setPreviousUuid] = useState("")
  const trashOnly = new URLSearchParams(location.search).get("filter") === "trash"

  const fetchChanges = useCallback(async () => {
    setLoading(true)
    setError("")
    try {
      const data = await (trashOnly ? api.trash.list() : api.changes.list()) || []
      setChanges(data)
    } catch (e) {
      setChanges([])
      setError(e instanceof Error ? e.message : t("加载失败", "Could not load"))
    }
    setLoading(false)
  }, [trashOnly, t])

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void fetchChanges()
    }, 0)
    return () => window.clearTimeout(timer)
  }, [activeProject, fetchChanges])

  const toggleCard = async (uuid: string) => {
    if (expandedUuid === uuid) {
      setExpandedUuid(null)
      setDetail(null)
      return
    }
    setDetailLoading(true)
    setPreviousUuid("")
    setExpandedUuid(uuid)
    try {
      setDetail(await (trashOnly ? api.trash.detail(uuid) : api.changes.detail(uuid)))
    } catch (error) {
      setExpandedUuid(null)
      setError(error instanceof Error ? error.message : t("加载详情失败", "Could not load details"))
    } finally {
      setDetailLoading(false)
    }
  }

  // What：提交审批时携带当前记忆的候选 UUID 和用户指定的替代目标。
  // Why：后端用 UUID 校验预览是否过期，限制本次保存的关系范围。
  const handleAction = async (uuid: string, action: "approve" | "reject") => {
    if (trashOnly && action === "approve" && !window.confirm(t("确认永久删除这条记忆？此操作不可恢复。", "Permanently delete this memory? This action is irreversible."))) return
    setActionLoading(true)
    setError("")
    try {
      if (trashOnly) {
        if (action === "approve") await api.trash.delete(uuid)
        else await api.trash.restore(uuid)
      } else if (action === "approve") {
        const related = detail?.memory_uuid === uuid ? detail.relation_candidates : undefined
        await api.changes.approve(uuid, related ? {
          supersedes_memory_uuid: previousUuid.trim() || undefined,
          related_memory_uuids: related.map((relation) => relation.to_memory_uuid),
        } : undefined)
      }
      else await api.changes.reject(uuid)
      setExpandedUuid(null)
      setDetail(null)
      await fetchChanges()
      window.dispatchEvent(new CustomEvent("changes-updated"))
    } catch (e) {
      if (e instanceof ApiError && e.code === "APPROVE_CONFLICT") setExpandedUuid(null)
      setError(e instanceof Error ? e.message : t("操作失败", "Operation failed"))
    } finally {
      setActionLoading(false)
    }
  }

  const visibleChanges = trashOnly ? changes.filter((change) => change.action === "delete") : changes
  const isThisDetail = detail?.memory_uuid === expandedUuid

  return (
    <div className="workspace-page">
      <div className="workspace-page-heading">
        <h1>{trashOnly ? t("回收站", "Trash") : t("待确认", "Pending review")}</h1>
        <Button variant="outline" size="sm" onClick={fetchChanges} disabled={loading}>{t("刷新", "Refresh")}</Button>
      </div>
      {loading ? (
        <div className="flex flex-col gap-3">
          {Array.from({ length: 3 }).map((_, i) => <Skeleton key={i} className="h-20 w-full rounded-xl" />)}
        </div>
      ) : error ? (
        <div className="text-center py-12">
          <p className="text-destructive mb-3">{error}</p>
          <Button variant="outline" size="sm" onClick={fetchChanges}>{t("重试", "Retry")}</Button>
        </div>
      ) : visibleChanges.length === 0 ? (
        <div className="workspace-empty">
          {trashOnly ? <Trash2 aria-hidden="true" /> : <ListChecks aria-hidden="true" />}
          <p>{trashOnly ? t("没有待处理的删除", "No memories in trash") : t("没有待确认的变更", "No changes awaiting review")}</p>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          {visibleChanges.map((c) => {
            const isExpanded = expandedUuid === c.memory_uuid
            return (
              <div
                key={c.memory_uuid}
                className={cn(
                  "workspace-content-card flex min-h-40 min-w-0 flex-col border bg-card transition-[background-color,border-color,box-shadow] hover:border-primary/30 hover:shadow-md",
                  isExpanded && "border-primary/70 bg-accent/20 shadow-md ring-1 ring-primary/15"
                )}
              >
                <div
                  className="flex min-h-0 flex-1 cursor-pointer flex-col gap-3 p-4"
                  onClick={() => toggleCard(c.memory_uuid)}
                >
                  <div className="flex min-w-0 items-start gap-2">
                    <span className="min-w-0 flex-1 truncate text-sm font-semibold leading-5 text-foreground">{c.title_norm}</span>
                    <Badge variant="outline" className="shrink-0 px-1.5 py-0 text-[10px]">{actionLabel[c.action] || c.action}</Badge>
                  </div>
                  <p className="line-clamp-3 min-h-[3.75rem] border-l-2 border-border pl-2 text-xs leading-5 text-muted-foreground">{c.summary || t("未填写摘要", "No summary")}</p>
                  {trashOnly && "trashed_at" in c && (
                    <p className="text-xs text-muted-foreground">
                      {t("进入回收站", "Moved to trash")} {formatDateTime(c.trashed_at, language)} {t("· 预计永久删除", "· Scheduled permanent deletion")} {formatDateTime(c.expires_at, language)}
                    </p>
                  )}
                  <div className="mt-auto flex items-center justify-between gap-2 rounded-md border bg-muted/20 px-2 py-1.5 text-[11px] text-muted-foreground">
                    <span>{t("创建", "Created")} {new Date(c.created_at).toLocaleDateString(language, { year: "numeric", month: "2-digit", day: "2-digit" })}</span>
                    <ChevronRight className="h-3.5 w-3.5 shrink-0" />
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      )}
      {expandedUuid && (
        <>
          <button
            type="button"
            aria-label={t("关闭变更详情", "Close change details")}
            className="fixed inset-0 z-30 cursor-default bg-black/5"
            onClick={() => { setExpandedUuid(null); setDetail(null) }}
          />
          <aside className="fixed inset-y-0 right-0 z-40 w-full max-w-3xl border-l bg-background shadow-xl sm:w-[720px]">
            <button
              type="button"
              aria-label={t("收回变更详情", "Dismiss change details")}
              className="absolute left-2 top-1/2 z-10 flex h-11 w-8 -translate-y-1/2 items-center justify-center rounded-md border bg-background text-muted-foreground shadow-sm hover:bg-accent sm:left-0 sm:-translate-x-full sm:rounded-l-md"
              onClick={() => { setExpandedUuid(null); setDetail(null) }}
            >
              <ChevronRight className="h-4 w-4" />
            </button>
            <div className="flex h-full flex-col gap-4 overflow-auto p-5">
              {detailLoading || !isThisDetail || !detail ? (
                <div className="rounded-md bg-muted/30 p-3 space-y-2">
                  <Skeleton className="h-4 w-3/4" />
                  <Skeleton className="h-4 w-1/2" />
                  <Skeleton className="h-80 w-full" />
                </div>
              ) : (
                <>
                  <div className="flex items-center justify-between gap-3 shrink-0">
                    <Badge variant="outline" className="text-[10px]">{actionLabel[detail.action] || detail.action}</Badge>
                  </div>
                  {trashOnly && "trashed_at" in detail && (
                    <div className="rounded-md border bg-muted/30 p-3 space-y-1 text-xs text-muted-foreground">
                      <div>{t("进入回收站：", "Moved to trash:")} {formatDateTime(detail.trashed_at, language)}</div>
                      <div>{t("预计永久删除：", "Scheduled permanent deletion:")} {formatDateTime(detail.expires_at, language)}</div>
                    </div>
                  )}
                  <FieldDiff beforeState={detail.before_state} afterState={detail.after_state} />
                  {detail.relation_candidates && (
                    <section className="space-y-3 rounded-md border p-3 text-sm">
                      <label className="block space-y-1">
                        <span>{t("替代旧记忆（可选）", "Replace an older memory (optional)")}</span>
                        <Input value={previousUuid} onChange={(event) => setPreviousUuid(event.target.value)} placeholder={t("旧记忆 UUID", "Previous memory UUID")} />
                      </label>
                      <h3 className="font-medium">{t("批准时添加的相关记忆", "Links to add on approval")}</h3>
                      {detail.relation_candidates.length === 0 && <p className="text-muted-foreground">{t("没有共同关键词候选", "No suggestions with shared keywords")}</p>}
                      <ul className="space-y-2">
                        {detail.relation_candidates.map(({ candidate }) => (
                          <li key={candidate.memory_uuid}>
                            <div>{candidate.title_norm}</div>
                            <div className="text-xs text-muted-foreground">{t("共同关键词：", "Shared keywords:")}{candidate.common_keywords.join("、")}</div>
                          </li>
                        ))}
                      </ul>
                    </section>
                  )}
                  <div className="flex gap-2 pt-2">
                    <Button variant="outline" size="sm" className="flex-1" onClick={() => handleAction(detail.memory_uuid, "reject")} disabled={actionLoading}>{trashOnly ? "恢复" : t("拒绝", "Reject")}</Button>
                    <Button variant={trashOnly ? "destructive" : "default"} size="sm" className="flex-1" onClick={() => handleAction(detail.memory_uuid, "approve")} disabled={actionLoading}>{trashOnly ? t("确认删除", "Confirm deletion") : t("批准", "Approve")}</Button>
                  </div>
                </>
              )}
            </div>
          </aside>
        </>
      )}
    </div>
  )
}
