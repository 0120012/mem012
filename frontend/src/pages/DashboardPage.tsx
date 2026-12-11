import { useEffect, useState } from "react"
import { Link } from "react-router-dom"
import { Activity, ArrowRight, ArrowUpRight, Clock3, Folder, GitBranch, Layers3, LibraryBig, type LucideIcon } from "lucide-react"
import { api, type ProjectInfo } from "@/api/client"
import { useAuth } from "@/auth/AuthContext"
import { Card } from "@/components/ui/card"
import { Button } from "@/components/ui/button"
import { MemoryActivityCalendar } from "@/components/MemoryActivityCalendar"
import { MemoryArtwork } from "@/components/MemoryArtwork"
import { loadMemoryActivity } from "@/pages/dashboardActivity"
import { useLanguage } from "@/lib/language"

type Result<T> = { status: "loading" } | { status: "ready"; value: T } | { status: "error" }
type MemoryActivity = Awaited<ReturnType<typeof loadMemoryActivity>>

export default function DashboardPage() {
  const { activeProject } = useAuth()
  return activeProject && <ProjectDashboard key={activeProject.project_id} project={activeProject} />
}

function ProjectDashboard({ project }: { project: ProjectInfo }) {
  const { t } = useLanguage()
  // 分别加载记忆活动、待确认数量和关系清单总数。
  // 不同请求独立处理结果，某项失败时其余统计仍可展示。
  const [today] = useState(() => new Date())
  const [memories, setMemories] = useState<Result<MemoryActivity>>({ status: "loading" })
  const [pending, setPending] = useState<Result<number>>({ status: "loading" })
  const [relations, setRelations] = useState<Result<number>>({ status: "loading" })

  useEffect(() => {
    const controller = new AbortController()
    const { signal } = controller

    function load<T>(request: Promise<T>, update: (result: Result<T>) => void) {
      void request.then(
        (value) => { if (!signal.aborted) update({ status: "ready", value }) },
        () => { if (!signal.aborted) update({ status: "error" }) },
      )
    }

    load(loadMemoryActivity(today, signal), setMemories)
    load(api.changes.count().then(({ count }) => count), setPending)
    load(api.graph.inventory(0).then(({ total }) => total), setRelations)
    return () => controller.abort()
  }, [today])

  const projectPath = `/${encodeURIComponent(project.project_id)}`
  return (
    <section className="workspace-page workspace-dashboard space-y-5 sm:space-y-6">
      <Card className="workspace-hero relative isolate flex min-h-[214px] items-center overflow-hidden rounded-2xl p-6 shadow-none sm:p-8 lg:min-h-[236px] lg:p-10">
        <MemoryArtwork />
        <div className="relative z-10 min-w-0">
          <div className="mb-4 inline-flex max-w-full items-center gap-2 rounded-full border border-white/15 bg-black/30 px-2.5 py-1 text-xs text-neutral-300">
            <Layers3 className="size-3.5 shrink-0" aria-hidden="true" />
            <span className="max-w-56 truncate">{project.display_name}</span>
          </div>
          <h1 className="text-[clamp(2rem,5vw,3.375rem)] leading-[1.08] font-semibold tracking-[-0.06em]">{t("记忆概览", "Memory overview")}</h1>
          <div className="mt-6 flex flex-wrap items-center gap-2.5">
            <Button asChild className="bg-neutral-100 text-neutral-950 hover:bg-neutral-300">
              <Link to={`${projectPath}/memories`}>{t("浏览记忆", "Browse memories")} <ArrowUpRight aria-hidden="true" className="size-4" /></Link>
            </Button>
            <Button asChild variant="ghost" className="text-neutral-300 hover:bg-white/10 hover:text-white">
              <Link to={`${projectPath}/graph`}>{t("查看图谱", "View graph")} <ArrowRight aria-hidden="true" className="size-4" /></Link>
            </Button>
          </div>
        </div>
      </Card>

      <dl className="workspace-metrics grid grid-cols-2 gap-3">
        <Metric label={t("记忆总数", "Total memories")} icon={LibraryBig} result={memories.status === "ready" ? { status: "ready", value: memories.value.total } : memories} />
        <Metric label={t("待确认", "Pending review")} icon={Clock3} result={pending} />
        <Metric label={t("关联总数", "Total links")} icon={GitBranch} result={relations} />
        <Metric label={t("类别数量", "Categories")} icon={Folder} result={{ status: "ready", value: project.categories.length }} />
      </dl>

      <Card className="workspace-panel overflow-hidden rounded-2xl shadow-none">
        <div className="flex flex-wrap items-start justify-between gap-3 border-b px-4 py-4 sm:px-6 sm:py-5">
          <div className="flex min-w-0 items-start gap-3">
            <span className="workspace-emblem hidden size-9 shrink-0 place-items-center rounded-[10px] sm:grid"><Activity aria-hidden="true" className="size-4" /></span>
            <div className="space-y-1">
              <h2 className="font-semibold tracking-tight">{t("每日记忆活动", "Daily memory activity")}</h2>
              <p className="text-xs leading-5 text-muted-foreground">{t("按活跃记忆的创建日期和最近更新日期统计，同一条记忆每天计一次。", "Counts active memories by creation and latest update date, once per memory per day.")}</p>
            </div>
          </div>
          <span className="rounded-full border px-2.5 py-1 text-xs text-muted-foreground">{t("近 365 天", "Last 365 days")}</span>
        </div>
        <div className="space-y-3 px-4 py-4 sm:px-6 sm:py-5">
          {memories.status === "ready" ? (
            <MemoryActivityCalendar today={today} counts={memories.value.dailyCounts} />
          ) : (
            <p className="flex min-h-38 items-center justify-center rounded-lg border border-dashed text-sm text-muted-foreground" role={memories.status === "error" ? "alert" : "status"}>
              {memories.status === "error" ? t("活动加载失败，请刷新重试", "Could not load activity. Refresh to try again.") : t("正在加载记忆活动…", "Loading memory activity…")}
            </p>
          )}
        </div>
      </Card>
    </section>
  )
}

function Metric({ label, icon: Icon, result }: { label: string; icon: LucideIcon; result: Result<number> }) {
  const { language, t } = useLanguage()
  return (
    <Card className="workspace-panel min-w-0 rounded-2xl p-3.5 shadow-none sm:p-4 xl:p-5">
      <dt className="flex min-h-8 items-center gap-2 text-xs font-medium text-muted-foreground sm:text-sm">
        <span className="workspace-emblem grid size-7 shrink-0 place-items-center rounded-lg"><Icon aria-hidden="true" className="size-3.5" strokeWidth={1.65} /></span>
        {label}
      </dt>
      <dd className="mt-3 text-[clamp(1.75rem,3.5vw,2.375rem)] leading-none font-medium tracking-[-0.055em] tabular-nums" aria-busy={result.status === "loading"}>
        {result.status === "ready" ? result.value.toLocaleString(language) : "—"}
        {result.status === "error" && <span className="mt-1 block text-xs font-normal text-muted-foreground" role="alert">{t("加载失败", "Could not load")}</span>}
      </dd>
    </Card>
  )
}
