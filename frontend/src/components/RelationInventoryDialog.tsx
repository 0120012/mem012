import { useEffect, useState } from "react"
import { api, type RelationInventory } from "@/api/client"
import { Button } from "@/components/ui/button"
import { useLanguage } from "@/lib/language"

// What：分页展示历史关系，并标记优先复核的边。
// Why：历史备注只是复核线索，界面保留两端记忆和当前类型供人工判断。
export function RelationInventoryDialog({ onClose }: { onClose: () => void }) {
  const { language, t } = useLanguage()
  const [page, setPage] = useState(0)
  const [inventory, setInventory] = useState<RelationInventory | null>(null)
  const [error, setError] = useState("")

  useEffect(() => {
    let current = true
    void api.graph.inventory(page).then(
      (result) => { if (current) setInventory(result) },
      (failure: unknown) => { if (current) setError(failure instanceof Error ? failure.message : t("盘点加载失败", "Could not load links")) },
    )
    return () => { current = false }
  }, [page, t])

  return (
    <div className="fixed inset-0 z-50 grid place-items-center bg-black/50 p-4" onClick={onClose}>
      <section aria-label={t("历史关系盘点", "Review existing links")} role="dialog" aria-modal="true" className="max-h-[85vh] w-full max-w-4xl overflow-auto rounded-lg border bg-card p-4" onClick={(event) => event.stopPropagation()}>
        <header className="flex items-center justify-between gap-3">
          <h2 className="font-semibold">{t("历史关系盘点", "Review existing links")}</h2>
          <Button size="sm" variant="outline" onClick={onClose}>{t("关闭", "Close")}</Button>
        </header>
        <p className="my-3 text-sm text-muted-foreground">{t("优先复核项依据当前类型和备注筛选。备注可编辑，请结合待确认变更或已有操作记录核对来源。", "Priority links are flagged by type and note. Check pending changes or existing records to verify their origin.")}</p>
        {error && <p role="alert" className="text-destructive">{error}</p>}
        {!inventory && !error && <p>{t("加载中…", "Loading…")}</p>}
        {inventory && <>
          <p className="mb-2 text-sm">{t(`共 ${inventory.total.toLocaleString(language)} 条 · 优先复核 ${inventory.priority_count.toLocaleString(language)} 条`, `${inventory.total.toLocaleString(language)} total · ${inventory.priority_count.toLocaleString(language)} for priority review`)}</p>
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead><tr><th>{t("关系 ID", "Link ID")}</th><th>{t("起点", "Source")}</th><th>{t("终点", "Target")}</th><th>{t("当前类型", "Current type")}</th><th>{t("复核状态", "Review status")}</th></tr></thead>
              <tbody>
                {inventory.relations.map((relation) => <tr key={relation.relation_uuid} className="border-t align-top">
                  <td className="p-2 font-mono">{relation.relation_uuid}</td>
                  <td className="p-2">{relation.source.title_norm}<div className="font-mono text-muted-foreground">{relation.source.memory_uuid}</div></td>
                  <td className="p-2">{relation.target.title_norm}<div className="font-mono text-muted-foreground">{relation.target.memory_uuid}</div></td>
                  <td className="p-2">{relation.relation_type}{relation.note && <div className="text-muted-foreground">{relation.note}</div>}</td>
                  <td className="p-2">{relation.priority_review ? t("优先复核", "Priority review") : t("保留", "Keep")}</td>
                </tr>)}
              </tbody>
            </table>
          </div>
          <div className="mt-3 flex items-center gap-2">
            <Button size="sm" variant="outline" disabled={page === 0} onClick={() => { setError(""); setPage(page - 1) }}>{t("上一页", "Previous")}</Button>
            <span className="text-sm">{t(`第 ${page + 1} 页`, `Page ${page + 1}`)}</span>
            <Button size="sm" variant="outline" disabled={(page + 1) * 50 >= inventory.total} onClick={() => { setError(""); setPage(page + 1) }}>{t("下一页", "Next")}</Button>
          </div>
        </>}
      </section>
    </div>
  )
}
