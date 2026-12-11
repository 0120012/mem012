import { Outlet, Link, useNavigate, useLocation } from "react-router-dom"
import { useAuth } from "@/auth/AuthContext"
import { useLanguage } from "@/lib/language"
import { LanguageMenu } from "@/components/LanguageMenu"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { LayoutDashboard, FileText, Clock, LogOut, Menu, X, Monitor, Moon, Sun, ChevronDown, ChevronRight, ChevronsUpDown, GitBranch, ShieldCheck, Trash2, Folder, Layers3 } from "lucide-react"
import { useState, useEffect } from "react"
import { cn } from "@/lib/utils"
import { api } from "@/api/client"
import type { ProjectInfo } from "@/api/client"
import "@/components/workspace.css"

type Theme = "system" | "light" | "dark"
type MobileSidebarState = "closed" | "nav" | "projects"

function getSystemTheme(): "light" | "dark" {
  if (typeof window === "undefined") return "dark"
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"
}

const THEME_KEY = "mem_theme"
const PROJECT_PATH_RE = /^\/[^/]+\/(dashboard|memories|changes|graph)(\/.*)?$/

export function Layout() {
  const { activeProject, projects, selectProject, logout } = useAuth()
  const { t } = useLanguage()
  const navItems = [
    { to: "/changes", icon: Clock, label: t("待确认", "Pending review") },
    { to: "/changes?filter=trash", icon: Trash2, label: t("回收站", "Trash") },
    { to: "/graph", icon: GitBranch, label: t("图谱", "Graph") },
    { to: "/auth", icon: ShieldCheck, label: t("授权", "Authorization") },
  ]
  const projectLabel = activeProject?.display_name || t("选择项目", "Select project")
  const projectSwitcherLabel = t(`切换项目，当前 ${projectLabel}`, `Switch project, current ${projectLabel}`)
  const navigate = useNavigate()
  const location = useLocation()
  const [mobileSidebarState, setMobileSidebarState] = useState<MobileSidebarState>("closed")
  const [openMemoryProjectId, setOpenMemoryProjectId] = useState("")
  const [pendingChangeState, setPendingChangeState] = useState({ projectId: "", count: 0 })
  const [projectOpen, setProjectOpen] = useState(false)
  const [theme, setTheme] = useState<Theme>(() => {
    if (typeof window === "undefined") return "system"
    return (localStorage.getItem(THEME_KEY) as Theme) || "dark"
  })

  // 同步主题到 <html>
  useEffect(() => {
    const root = document.documentElement
    const applied = theme === "system" ? getSystemTheme() : theme
    root.classList.toggle("dark", applied === "dark")
    localStorage.setItem(THEME_KEY, theme)
  }, [theme])

  const activeProjectId = activeProject?.project_id || ""
  const memoryOpen = Boolean(activeProjectId) && openMemoryProjectId === activeProjectId
  const memoryCategories = activeProject?.categories || []

  useEffect(() => {
    if (!activeProjectId) return
    let cancelled = false
    void api.changes.count()
      .then((data) => {
        if (!cancelled) setPendingChangeState({ projectId: activeProjectId, count: data?.count || 0 })
      })
      .catch(() => {
        if (!cancelled) setPendingChangeState({ projectId: activeProjectId, count: 0 })
      })
    return () => {
      cancelled = true
    }
  }, [activeProjectId, location.pathname, location.search])

  // What：监听 ChangesPage 派发的 changes-updated 事件，刷新待确认计数。
  // Why：approve/reject 不改变 URL，Layout 的 useEffect 不会自动重取，需显式通知。
  useEffect(() => {
    const handler = () => {
      if (!activeProjectId) return
      void api.changes.count()
        .then((data) => setPendingChangeState({ projectId: activeProjectId, count: data?.count || 0 }))
        .catch(() => setPendingChangeState({ projectId: activeProjectId, count: 0 }))
    }
    window.addEventListener("changes-updated", handler)
    return () => window.removeEventListener("changes-updated", handler)
  }, [activeProjectId])

  // 监听系统主题变化
  useEffect(() => {
    if (theme !== "system") return
    const mq = window.matchMedia("(prefers-color-scheme: dark)")
    const handler = () => {
      document.documentElement.classList.toggle("dark", mq.matches)
    }
    mq.addEventListener("change", handler)
    return () => mq.removeEventListener("change", handler)
  }, [theme])

  const handleLogout = () => {
    logout()
    navigate("/login")
  }

  const openMobileSidebar = () => {
    setMobileSidebarState("nav")
  }

  const closeMobileSidebar = () => {
    setMobileSidebarState("closed")
  }

  const handleMobileProjectSelect = (project: ProjectInfo) => {
    selectProject(project)
    closeMobileSidebar()
  }

  const toggleMobileProjects = () => {
    setMobileSidebarState((state) => state === "projects" ? "nav" : state === "nav" ? "projects" : "closed")
  }

  const handleMemoryToggle = () => {
    const nextOpen = !memoryOpen
    setOpenMemoryProjectId(nextOpen ? activeProjectId : "")
  }

  const projectPathMatch = location.pathname.match(PROJECT_PATH_RE)
  const normalizedPath = projectPathMatch ? `/${projectPathMatch[1]}${projectPathMatch[2] || ""}` : location.pathname
  const projectPrefix = activeProjectId ? `/${encodeURIComponent(activeProjectId)}` : ""
  const projectHref = (path: string) => path === "/auth" ? path : `${projectPrefix}${path}`
  const currentPath = `${normalizedPath}${location.search}`
  const categoryFilter = new URLSearchParams(location.search).get("category")?.trim() || ""
  const memoriesActive = normalizedPath === "/memories"
  const dashboardActive = normalizedPath === "/dashboard"
  const dashboardLabel = t("概览", "Dashboard")
  const memoriesLabel = t("记忆", "Memories")
  const pageTitle = dashboardActive ? dashboardLabel : memoriesActive ? (categoryFilter || memoriesLabel) : navItems.find((item) => item.to === currentPath)?.label ?? "Mem"
  const toggleCategoriesLabel = memoryOpen ? t("收起类别", "Collapse categories") : t("展开类别", "Expand categories")
  // 当前主题图标组件
  const ThemeIcon = theme === "system" ? Monitor : theme === "dark" ? Moon : Sun
  const mobileSidebarOpen = mobileSidebarState !== "closed"
  const mobileProjectOpen = mobileSidebarState === "projects"
  const pendingChangeCount = pendingChangeState.projectId === activeProjectId ? pendingChangeState.count : 0
  const hasPendingChanges = pendingChangeCount > 0
  const memoryCategoryPath = (category: string) => {
    const params = new URLSearchParams(memoriesActive ? location.search : "")
    params.delete("filter")
    params.delete("keyword")
    params.delete("date_from")
    params.delete("date_to")
    params.delete("date_field")
    params.delete("page")
    params.set("category", category)
    const search = params.toString()
    return `${projectPrefix}/memories${search ? `?${search}` : ""}`
  }

  return (
    <div className="workspace-shell flex min-h-dvh bg-background">
      {/* 左侧栏 */}
      <aside className="workspace-sidebar sticky top-0 hidden h-dvh w-56 shrink-0 flex-col border-r sm:flex lg:w-60">
        {/* 品牌和项目切换分行，保持导航层级清晰。 */}
        <div className="workspace-brand-row flex shrink-0 items-center border-b px-5">
          <Link to={projectHref("/dashboard")} className="flex items-center gap-2.5 rounded-md text-foreground transition-opacity hover:opacity-75">
            <span className="flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-[11px] bg-black"><img src="/mem-thick-black.png" alt="" className="size-full scale-[1.8] object-cover" /></span>
            <span className="text-[22px] font-bold tracking-[-0.06em]">Mem</span>
          </Link>
        </div>
        <div className="px-4 pb-4 pt-4">
          <DropdownMenu open={projectOpen} onOpenChange={setProjectOpen}>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="sm" aria-label={projectSwitcherLabel} className="workspace-project h-11 w-full min-w-0 justify-start gap-2.5 px-2.5 text-sm font-medium shadow-none">
                <span className="workspace-project-icon grid size-6 shrink-0 place-items-center rounded-md"><Layers3 className="size-3.5" /></span>
                <span className="truncate">{projectLabel}</span>
                <ChevronsUpDown className="ml-auto size-3.5 shrink-0 text-muted-foreground" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" sideOffset={6} className="w-(--radix-dropdown-menu-trigger-width)">
              {projects.map((p: ProjectInfo) => (
                <DropdownMenuItem key={p.project_id} onClick={() => selectProject(p)} className="text-sm">
                  {p.display_name}
                  {activeProject?.project_id === p.project_id && <span className="ml-auto text-muted-foreground text-xs">{t("当前", "Current")}</span>}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        <nav aria-label={t("工作区导航", "Workspace navigation")} className="workspace-nav flex-1 space-y-1 overflow-y-auto px-3 pb-4 pt-3">
          <div className="px-3 pb-2 text-[11px] font-medium tracking-wide text-muted-foreground">{t("工作区", "Workspace")}</div>
          <Link to={projectHref("/dashboard")} aria-current={dashboardActive ? "page" : undefined} className={cn(
            "flex items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors",
            dashboardActive ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
          )}>
            <LayoutDashboard aria-hidden="true" className="h-4 w-4" />{dashboardLabel}
          </Link>
          <div data-active={memoriesActive || undefined} className={cn(
            "workspace-memory-nav flex w-full items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors",
            memoriesActive ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
          )}>
            <Link to={projectHref("/memories")} aria-current={memoriesActive && !categoryFilter ? "page" : undefined} className="flex min-w-0 flex-1 items-center gap-2">
              <FileText className="h-4 w-4" />
              <span className="flex-1 text-left">{memoriesLabel}</span>
            </Link>
            <button type="button" aria-expanded={memoryOpen} aria-label={toggleCategoriesLabel} onClick={handleMemoryToggle} className="shrink-0 rounded-sm p-1 hover:bg-accent">
              <ChevronDown className={cn("h-3 w-3 text-muted-foreground transition-transform", memoryOpen && "rotate-180")} />
            </button>
          </div>
          {memoryOpen && (
            <div className="ml-5 border-l pl-2">
              {memoryCategories.map((category) => (
                <Link key={category} to={memoryCategoryPath(category)} aria-current={memoriesActive && categoryFilter === category ? "page" : undefined} className={cn(
                  "flex w-full items-center gap-2 rounded-md px-3 py-1.5 text-sm transition-colors",
                  categoryFilter === category ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
                )}>
                  <Folder className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate text-left">{category}</span>
                </Link>
              ))}
            </div>
          )}
          {navItems.map((item) => {
            const active = currentPath === item.to
            return (
              <Link key={item.to} to={projectHref(item.to)} aria-current={active ? "page" : undefined} className={cn(
                "flex items-center gap-2 px-3 py-2 rounded-md text-sm transition-colors",
                active ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
              )}>
                <item.icon className="h-4 w-4" />
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                {item.to === "/changes" && hasPendingChanges && (
                  <span className="workspace-count" aria-label={t(`${pendingChangeCount} 条待确认记忆`, `${pendingChangeCount} pending changes`)}>{pendingChangeCount}</span>
                )}
              </Link>
            )
          })}
        </nav>
        <div className="mx-3 space-y-1 border-t py-3">
          <button onClick={handleLogout} className="flex items-center gap-2 px-3 py-2 rounded-md text-sm text-muted-foreground hover:text-foreground hover:bg-accent/50 w-full text-left transition-colors">
            <LogOut className="h-4 w-4" />{t("退出", "Sign out")}
          </button>
        </div>
      </aside>

      {/* 移动端侧栏 */}
      {mobileSidebarOpen && <div className="fixed inset-0 z-40 bg-black/50 sm:hidden" onClick={closeMobileSidebar} />}
      <aside inert={!mobileSidebarOpen} className={cn(
        "workspace-sidebar fixed inset-y-0 left-0 z-50 flex w-[min(17rem,85vw)] flex-col border-r transition-transform duration-200 motion-reduce:transition-none sm:hidden",
        mobileSidebarOpen ? "translate-x-0" : "-translate-x-full"
      )}>
        <div className="workspace-brand-row flex shrink-0 items-center justify-between border-b px-4">
          <Link to={projectHref("/dashboard")} onClick={closeMobileSidebar} className="flex items-center gap-2.5 text-foreground">
            <span className="flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-[11px] bg-black"><img src="/mem-thick-black.png" alt="" className="size-full scale-[1.8] object-cover" /></span>
            <span className="text-[22px] font-bold tracking-[-0.06em]">Mem</span>
          </Link>
          <Button variant="ghost" size="icon" aria-label={t("关闭侧栏", "Close sidebar")} onClick={closeMobileSidebar}><X className="h-4 w-4" /></Button>
        </div>
        <div className="px-4 pb-4 pt-4">
          <Button variant="outline" size="sm" aria-label={projectSwitcherLabel} aria-expanded={mobileProjectOpen} onClick={toggleMobileProjects} className="workspace-project h-11 w-full min-w-0 justify-start gap-2.5 px-2.5 text-sm font-medium shadow-none">
            <span className="workspace-project-icon grid size-6 shrink-0 place-items-center rounded-md"><Layers3 className="size-3.5" /></span>
            <span className="truncate">{projectLabel}</span>
            <ChevronsUpDown className="ml-auto size-3.5 shrink-0 text-muted-foreground" />
          </Button>
        </div>
        {mobileProjectOpen && (
          <div className="border-b px-2 py-2">
            {projects.map((p: ProjectInfo) => (
              <button key={p.project_id} type="button" onClick={() => handleMobileProjectSelect(p)} className="flex w-full items-center rounded-md px-3 py-2 text-left text-sm text-muted-foreground hover:bg-accent/50 hover:text-foreground">
                <span className="min-w-0 flex-1 truncate">{p.display_name}</span>
                {activeProject?.project_id === p.project_id && <span className="ml-2 shrink-0 text-xs">{t("当前", "Current")}</span>}
              </button>
            ))}
          </div>
        )}
        <nav aria-label={t("工作区导航", "Workspace navigation")} className="workspace-nav flex-1 space-y-1 overflow-y-auto px-3 pb-4 pt-3">
          <div className="px-3 pb-2 text-[11px] font-medium tracking-wide text-muted-foreground">{t("工作区", "Workspace")}</div>
          <Link to={projectHref("/dashboard")} onClick={closeMobileSidebar} aria-current={dashboardActive ? "page" : undefined} className={cn(
            "flex items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors",
            dashboardActive ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
          )}>
            <LayoutDashboard aria-hidden="true" className="h-4 w-4" />{dashboardLabel}
          </Link>
          <div data-active={memoriesActive || undefined} className={cn(
            "workspace-memory-nav flex w-full items-center gap-2 rounded-md px-3 py-2 text-sm transition-colors",
            memoriesActive ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
          )}>
            <Link to={projectHref("/memories")} aria-current={memoriesActive && !categoryFilter ? "page" : undefined} onClick={closeMobileSidebar} className="flex min-w-0 flex-1 items-center gap-2">
              <FileText className="h-4 w-4" />
              <span className="flex-1 text-left">{memoriesLabel}</span>
            </Link>
            <button type="button" aria-expanded={memoryOpen} aria-label={toggleCategoriesLabel} onClick={handleMemoryToggle} className="shrink-0 rounded-sm p-1 hover:bg-accent">
              <ChevronDown className={cn("h-3 w-3 text-muted-foreground transition-transform", memoryOpen && "rotate-180")} />
            </button>
          </div>
          {memoryOpen && (
            <div className="ml-5 border-l pl-2">
              {memoryCategories.map((category) => (
                <Link key={category} to={memoryCategoryPath(category)} aria-current={memoriesActive && categoryFilter === category ? "page" : undefined} onClick={closeMobileSidebar} className={cn(
                  "flex w-full items-center gap-2 rounded-md px-3 py-1.5 text-sm transition-colors",
                  categoryFilter === category ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
                )}>
                  <Folder className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate text-left">{category}</span>
                </Link>
              ))}
            </div>
          )}
          {navItems.map((item) => {
            const active = currentPath === item.to
            return (
              <Link key={item.to} to={projectHref(item.to)} aria-current={active ? "page" : undefined} onClick={closeMobileSidebar} className={cn(
                "flex items-center gap-2 px-3 py-2 rounded-md text-sm transition-colors",
                active ? "bg-accent text-foreground font-medium" : "text-muted-foreground hover:text-foreground hover:bg-accent/50"
              )}>
                <item.icon className="h-4 w-4" />
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                {item.to === "/changes" && hasPendingChanges && (
                  <span className="workspace-count" aria-label={t(`${pendingChangeCount} 条待确认记忆`, `${pendingChangeCount} pending changes`)}>{pendingChangeCount}</span>
                )}
              </Link>
            )
          })}
        </nav>
        <div className="mx-3 space-y-1 border-t py-3">
          <button onClick={handleLogout} className="flex items-center gap-2 px-3 py-2 rounded-md text-sm text-muted-foreground hover:text-foreground hover:bg-accent/50 w-full text-left transition-colors">
            <LogOut className="h-4 w-4" />{t("退出", "Sign out")}
          </button>
        </div>
      </aside>

      {/* 右侧：顶栏 + 内容 */}
      <div className="flex-1 min-w-0 flex flex-col">
        {/* 顶栏 */}
        <header className="workspace-topbar workspace-gutter sticky top-0 z-20 flex shrink-0 items-center gap-2 border-b sm:gap-3">
          {/* 移动汉堡 */}
          <Button variant="ghost" size="icon" aria-label={t("打开侧栏", "Open sidebar")} aria-expanded={mobileSidebarOpen} className="size-8 sm:hidden" onClick={openMobileSidebar}>
            <Menu className="h-4 w-4" />
          </Button>

          {/* 页面标题 */}
          <div className="flex min-w-0 items-center gap-2 text-sm">
            <Link to={projectHref("/dashboard")} className="max-w-28 truncate rounded-sm text-muted-foreground hover:text-foreground sm:max-w-48">{activeProject?.display_name || "Mem"}</Link>
            <ChevronRight aria-hidden="true" className="size-3.5 shrink-0 text-muted-foreground" />
            <span className="truncate font-medium text-foreground">{pageTitle}</span>
          </div>

          <div className="flex-1" />

          {/* 主题切换 */}
          <LanguageMenu className="size-8 shrink-0 shadow-none" />
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="icon" aria-label={t("切换主题", "Theme")} className="ml-auto size-8 shadow-none">
                <ThemeIcon className="h-4 w-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-36">
              <DropdownMenuItem onClick={() => setTheme("light")} className="text-sm gap-2">
                <Sun className="h-4 w-4" />{t("浅色", "Light")}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => setTheme("dark")} className="text-sm gap-2">
                <Moon className="h-4 w-4" />{t("深色", "Dark")}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => setTheme("system")} className="text-sm gap-2">
                <Monitor className="h-4 w-4" />{t("系统", "System")}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </header>

        <main className="relative min-w-0 flex-1">
          <Outlet />
        </main>
      </div>
    </div>
  )
}
