import { useState, useEffect, useCallback, useRef, type ChangeEvent, type CompositionEvent, type CSSProperties, type FormEvent } from "react"
import { Link, useSearchParams } from "react-router-dom"
import { ApiError, api, type MemoryItem } from "@/api/client"
import { useAuth } from "@/auth/AuthContext"
import { Badge } from "@/components/ui/badge"
import { Skeleton } from "@/components/ui/skeleton"
import { Button } from "@/components/ui/button"
import { Calendar } from "@/components/ui/calendar"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { cn } from "@/lib/utils"
import { useLanguage } from "@/lib/language"
import { enUS, zhCN } from "react-day-picker/locale"
import { CalendarDays, ChevronDown, ChevronRight, Copy, Folder, LibraryBig, Minus, Pencil, Plus, X } from "lucide-react"

type MonacoEditor = import("monaco-editor").editor.IStandaloneCodeEditor

function currentMonacoTheme() {
  return document.documentElement.classList.contains("dark") ? "vs-dark" : "vs"
}

function MemoryContentEditor({ readOnly, value, onChange }: { readOnly: boolean; value: string; onChange?: (value: string) => void }) {
  const hostRef = useRef<HTMLDivElement>(null)
  const editorRef = useRef<MonacoEditor | null>(null)

  useEffect(() => {
    // What：在内容区域挂载 Monaco 编辑器实例。
    // Why：Monaco 体积较大，动态加载可避免记忆列表首屏直接拉取编辑器主包。
    let disposed = false
    let observer: MutationObserver | null = null
    let changeListener: { dispose: () => void } | null = null
    void import("monaco-editor").then((monaco) => {
      if (disposed || !hostRef.current) return
      const editor = monaco.editor.create(hostRef.current, {
        value,
        language: "markdown",
        theme: currentMonacoTheme(),
        readOnly,
        automaticLayout: true,
        minimap: { enabled: false },
        scrollBeyondLastLine: false,
        wordWrap: "on",
      })
      changeListener = editor.onDidChangeModelContent(() => onChange?.(editor.getValue()))
      observer = new MutationObserver(() => monaco.editor.setTheme(currentMonacoTheme()))
      observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] })
      editorRef.current = editor
    })
    return () => {
      disposed = true
      observer?.disconnect()
      changeListener?.dispose()
      editorRef.current?.dispose()
      editorRef.current = null
    }
  }, [])

  useEffect(() => {
    editorRef.current?.updateOptions({ readOnly })
  }, [readOnly])

  useEffect(() => {
    const editor = editorRef.current
    if (editor && editor.getValue() !== value) {
      editor.setValue(value)
    }
  }, [value])

  return <div id="memory-content" className="min-h-64 flex-1 overflow-hidden rounded-md border" ref={hostRef} />
}

type MemoryDateField = "created_at" | "updated_at"
type MemoryListRequest = {
  page: number
  category: string
  filter: string
  dateField: MemoryDateField
  dateFrom: string
  dateTo: string
}
const MEMORY_PAGE_SIZE = 12

function parseMemoryPage(value: string | null) {
  const page = Number.parseInt(value || "", 10)
  return Number.isSafeInteger(page) && page > 0 ? page : 1
}

function memoryMatchesDateRange(memory: MemoryItem, field: MemoryDateField, from: string, to: string) {
  const memoryTime = new Date(memory[field]).getTime()
  const fromTime = from ? new Date(`${from}T00:00:00`).getTime() : NaN
  const toTime = to ? new Date(`${to}T23:59:59.999`).getTime() : NaN
  if (Number.isNaN(memoryTime)) return false
  if (!Number.isNaN(fromTime) && memoryTime < fromTime) return false
  if (!Number.isNaN(toTime) && memoryTime > toTime) return false
  return true
}

function dateToInputValue(date: Date) {
  const year = date.getFullYear()
  const month = String(date.getMonth() + 1).padStart(2, "0")
  const day = String(date.getDate()).padStart(2, "0")
  return `${year}-${month}-${day}`
}

export function MemoriesPage() {
  const { language, t } = useLanguage()
  const statusLabel: Record<string, string> = {
    active: t("活跃", "Active"),
    archived: t("已归档", "Archived"),
    deleted: t("已删除", "Deleted"),
  }
  const { activeProject } = useAuth()
  const [searchParams, setSearchParams] = useSearchParams()
  const [memories, setMemories] = useState<MemoryItem[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState("")
  const [selectedUuid, setSelectedUuid] = useState<string | null>(null)
  const [isEditing, setIsEditing] = useState(false)
  const [copiedUuid, setCopiedUuid] = useState("")
  const titleInputRef = useRef<HTMLInputElement>(null)
  const summaryInputRef = useRef<HTMLTextAreaElement>(null)
  const recallWhenInputRef = useRef<HTMLTextAreaElement>(null)
  const [editorKeywords, setEditorKeywords] = useState<string[]>([])
  const [contentDraft, setContentDraft] = useState("")
  const [keywordDraft, setKeywordDraft] = useState("")
  const [keywordInputOpen, setKeywordInputOpen] = useState(false)
  const [keywordError, setKeywordError] = useState("")
  const [createOpen, setCreateOpen] = useState(false)
  const [creating, setCreating] = useState(false)
  const [createError, setCreateError] = useState("")
  const [dateFromOpen, setDateFromOpen] = useState(false)
  const [dateToOpen, setDateToOpen] = useState(false)
  const memoryFilterComposingRef = useRef(false)
  const [composingMemoryFilter, setComposingMemoryFilter] = useState<string | null>(null)
  const categoryFilter = searchParams.get("category")?.trim() || ""
  const filterQuery = searchParams.get("filter")?.trim() || ""
  const memoryFilterInput = (composingMemoryFilter ?? searchParams.get("filter")) || ""
  const memoryFilter = memoryFilterInput.trim().toLocaleLowerCase("zh-CN")
  const [debouncedFilter, setDebouncedFilter] = useState(filterQuery)
  const dateField: MemoryDateField = searchParams.get("date_field") === "created_at" ? "created_at" : "updated_at"
  const dateFieldLabel = dateField === "created_at" ? t("创建时间", "Created at") : t("更新时间", "Updated at")
  const dateFrom = searchParams.get("date_from")?.trim() || ""
  const dateTo = searchParams.get("date_to")?.trim() || ""
  const page = parseMemoryPage(searchParams.get("page"))
  const projectPrefix = activeProject ? `/${encodeURIComponent(activeProject.project_id)}` : ""
  const categoryOptions = (activeProject?.categories || []).filter((category) => category !== "init")
  const categories = Array.from(new Set([...categoryOptions, ...memories.map((m) => m.category).filter(Boolean)])).sort((a, b) => a.localeCompare(b, "zh-CN"))
  const visibleMemories = memories.filter((m) => {
    if (categoryFilter && m.category !== categoryFilter) return false
    if ((dateFrom || dateTo) && !memoryMatchesDateRange(m, dateField, dateFrom, dateTo)) return false
    if (!memoryFilter) return true
    return [m.memory_uuid, m.title_norm, m.summary, m.content, m.recall_when, ...(m.keywords || [])].some((value) =>
      value?.toLocaleLowerCase("zh-CN").includes(memoryFilter)
    )
  })
  const selectedMemory = visibleMemories.find((m) => m.memory_uuid === selectedUuid) || null
  const canGoNext = memories.length === MEMORY_PAGE_SIZE

  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedFilter(filterQuery), 250)
    return () => window.clearTimeout(timer)
  }, [filterQuery])

  const fetchMemories = useCallback(async (request: MemoryListRequest) => {
    setLoading(true)
    setError("")
    try {
      const data = await api.memories.list({
        limit: MEMORY_PAGE_SIZE,
        offset: (request.page - 1) * MEMORY_PAGE_SIZE,
        category: request.category || undefined,
        filter: request.filter || undefined,
        dateField: request.dateField,
        dateFrom: request.dateFrom || undefined,
        dateTo: request.dateTo || undefined,
      })
      setMemories(data || [])
    } catch (e) {
      setMemories([])
      setError(e instanceof Error ? e.message : t("加载失败", "Could not load"))
    }
    setLoading(false)
  }, [t])

  const updateMemoryFilter = (value: string) => {
    const params = new URLSearchParams(searchParams)
    const filter = value.trim()
    if (filter) params.set("filter", filter)
    else params.delete("filter")
    params.delete("keyword")
    params.delete("page")
    setSearchParams(params, { replace: true })
  }

  const handleMemoryFilterChange = (event: ChangeEvent<HTMLInputElement>) => {
    const value = event.target.value
    const isComposing = memoryFilterComposingRef.current || Boolean((event.nativeEvent as { isComposing?: boolean }).isComposing)
    if (isComposing) {
      setComposingMemoryFilter(value)
      return
    }
    updateMemoryFilter(value)
  }

  const handleMemoryFilterCompositionStart = (event: CompositionEvent<HTMLInputElement>) => {
    memoryFilterComposingRef.current = true
    setComposingMemoryFilter(event.currentTarget.value)
  }

  const handleMemoryFilterCompositionEnd = (event: CompositionEvent<HTMLInputElement>) => {
    const value = event.currentTarget.value
    memoryFilterComposingRef.current = false
    setComposingMemoryFilter(null)
    updateMemoryFilter(value)
  }

  const updateCategoryFilter = (category: string) => {
    const params = new URLSearchParams(searchParams)
    params.delete("filter")
    params.delete("keyword")
    params.delete("date_from")
    params.delete("date_to")
    params.delete("date_field")
    params.delete("page")
    if (category) params.set("category", category)
    else params.delete("category")
    setSearchParams(params, { replace: true })
  }

  const updateDateFilter = (key: "date_from" | "date_to", value: string) => {
    const params = new URLSearchParams(searchParams)
    if (value) params.set(key, value)
    else params.delete(key)
    params.delete("page")
    setSearchParams(params, { replace: true })
  }

  const updateDateField = (field: MemoryDateField) => {
    const params = new URLSearchParams(searchParams)
    params.set("date_field", field)
    params.delete("page")
    setSearchParams(params, { replace: true })
  }

  const updatePage = (nextPage: number) => {
    const params = new URLSearchParams(searchParams)
    if (nextPage <= 1) params.delete("page")
    else params.set("page", String(nextPage))
    setSearchParams(params, { replace: true })
    setSelectedUuid(null)
  }

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void fetchMemories({ page, category: categoryFilter, filter: debouncedFilter, dateField, dateFrom, dateTo })
    }, 0)
    return () => window.clearTimeout(timer)
  }, [activeProject, categoryFilter, dateField, dateFrom, dateTo, debouncedFilter, fetchMemories, page])

  const fetchCurrentMemories = () => fetchMemories({ page, category: categoryFilter, filter: debouncedFilter, dateField, dateFrom, dateTo })

  const resetEditorState = (memory: MemoryItem | null) => {
    setIsEditing(false)
    setCopiedUuid("")
    setEditorKeywords(memory?.keywords || [])
    setContentDraft(memory?.content || "")
    setKeywordDraft("")
    setKeywordInputOpen(false)
    setKeywordError("")
  }

  const closeSelectedMemory = () => {
    setSelectedUuid(null)
    resetEditorState(null)
  }

  const toggleCard = (memory: MemoryItem) => {
    const nextMemory = selectedUuid === memory.memory_uuid ? null : memory
    setSelectedUuid(nextMemory?.memory_uuid || null)
    resetEditorState(nextMemory)
  }

  const copySelectedUuid = async () => {
    if (!selectedMemory) return
    try {
      await navigator.clipboard.writeText(selectedMemory.memory_uuid)
      setCopiedUuid(selectedMemory.memory_uuid)
      window.setTimeout(() => setCopiedUuid((current) => current === selectedMemory.memory_uuid ? "" : current), 1200)
    } catch {
      setCopiedUuid("")
    }
  }

  const addKeyword = () => {
    const keyword = keywordDraft.trim()
    if (!keyword) {
      setKeywordError(t("关键词不能为空", "Enter a keyword"))
      return
    }
    if (editorKeywords.includes(keyword)) {
      setKeywordError(t("关键词已存在", "This keyword already exists"))
      return
    }
    setEditorKeywords((current) => [...current, keyword])
    setKeywordDraft("")
    setKeywordInputOpen(false)
    setKeywordError("")
  }

  const removeKeyword = (keyword: string) => {
    if (editorKeywords.length <= 1) {
      setKeywordError(t("关键词至少保留一个", "Keep at least one keyword"))
      return
    }
    setEditorKeywords((current) => current.filter((item) => item !== keyword))
    setKeywordError("")
  }

  const cancelEditing = () => {
    setEditorKeywords(selectedMemory?.keywords || [])
    setContentDraft(selectedMemory?.content || "")
    setKeywordDraft("")
    setKeywordInputOpen(false)
    setKeywordError("")
    setIsEditing(false)
  }

  const saveSelectedMemory = async () => {
    if (!selectedMemory) return
    const title = titleInputRef.current?.value.trim() || ""
    if (!title || !contentDraft.trim() || editorKeywords.length === 0) {
      setKeywordError(t("标题、内容和关键词不能为空", "Title, content, and keywords are required"))
      return
    }
    const summary = summaryInputRef.current?.value.trim() || ""
    const recallWhen = recallWhenInputRef.current?.value.trim() || ""
    try {
      await api.memories.update(selectedMemory.memory_uuid, {
        expected_revision: selectedMemory.revision,
        title_norm: title,
        summary: summary || null,
        recall_when: recallWhen || null,
        content: contentDraft,
        keywords: editorKeywords,
      })
      await fetchCurrentMemories()
      setIsEditing(false)
    } catch (error) {
      if (error instanceof ApiError && error.code === "MEMORY_UPDATE_CONFLICT") {
        setKeywordError(t("记忆已被更新，请刷新后重试", "This memory has changed. Refresh and try again."))
        return
      }
      setKeywordError(error instanceof Error ? error.message : t("保存失败", "Could not save"))
    }
  }

  // What：收集新建表单并提交一条记忆。
  // Why：统一在页面层校验必填项和拆分关键词，避免把空值直接交给接口。
  const createMemory = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const formElement = event.currentTarget
    const form = new FormData(formElement)
    const title = String(form.get("title") || "").trim()
    const content = String(form.get("content") || "").trim()
    const keywords = String(form.get("keywords") || "").split(/[，,]/).map((item) => item.trim()).filter(Boolean)
    if (!title || !content || keywords.length === 0) {
      setCreateError(t("标题、内容和关键词不能为空", "Title, content, and keywords are required"))
      return
    }
    setCreating(true)
    setCreateError("")
    try {
      await api.memories.create({
        category: String(form.get("category") || "").trim() || undefined,
        title,
        content,
        summary: String(form.get("summary") || "").trim() || null,
        recall_when: String(form.get("recall_when") || "").trim() || null,
        keywords,
      })
      formElement.reset()
      setCreateOpen(false)
      window.dispatchEvent(new Event("changes-updated"))
      await fetchCurrentMemories()
    } catch (error) {
      setCreateError(error instanceof Error ? error.message : t("创建失败", "Could not create"))
    } finally {
      setCreating(false)
    }
  }

  return (
    <div className="workspace-page">
      <div className="workspace-page-heading">
        <h1>{memoryFilter || categoryFilter || t("记忆", "Memories")}</h1>
        <div className="flex items-center gap-2">
          <Button size="sm" onClick={() => { setCreateError(""); setCreateOpen(true) }}>
            <Plus className="h-4 w-4" />{t("新建", "New memory")}
          </Button>
          <Button variant="outline" size="sm" onClick={fetchCurrentMemories} disabled={loading}>{t("刷新", "Refresh")}</Button>
        </div>
      </div>
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent className="max-h-[90vh] overflow-auto">
          <DialogHeader>
            <DialogTitle>{t("新建记忆", "New memory")}</DialogTitle>
            <DialogDescription>{t("填写记忆内容后提交，提交后等待审核。", "Submit a memory for review.")}</DialogDescription>
          </DialogHeader>
          <form onSubmit={createMemory} className="grid gap-4">
            <div className="grid gap-2">
              <Label htmlFor="create-memory-category">{t("类别", "Category")}</Label>
              <select
                id="create-memory-category"
                name="category"
                defaultValue={categoryOptions.includes(categoryFilter) ? categoryFilter : categoryOptions[0] || ""}
                required
                disabled={categoryOptions.length === 0}
                className="flex h-9 w-full rounded-md border border-input bg-transparent px-3 py-1 text-base shadow-sm transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 md:text-sm"
              >
                {categoryOptions.length === 0 ? (
                  <option value="">{t("暂无可用类别", "No categories available")}</option>
                ) : (
                  categoryOptions.map((category) => <option key={category} value={category}>{category}</option>)
                )}
              </select>
            </div>
            <div className="grid gap-2">
              <Label htmlFor="create-memory-title">{t("标题", "Title")} <span className="text-destructive">*</span></Label>
              <Input id="create-memory-title" name="title" autoFocus />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="create-memory-summary">{t("摘要", "Summary")}</Label>
              <textarea id="create-memory-summary" name="summary" className="min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring" />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="create-memory-recall-when">{t("召回时机", "When to recall")}</Label>
              <textarea id="create-memory-recall-when" name="recall_when" className="min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring" />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="create-memory-keywords">{t("关键词", "Keywords")} <span className="text-destructive">*</span></Label>
              <Input id="create-memory-keywords" name="keywords" placeholder={t("多个关键词用逗号分隔", "Separate keywords with commas")} />
            </div>
            <div className="grid gap-2">
              <Label htmlFor="create-memory-content">{t("内容", "Content")} <span className="text-destructive">*</span></Label>
              <textarea id="create-memory-content" name="content" className="min-h-40 w-full rounded-md border border-input bg-transparent px-3 py-2 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring" />
            </div>
            {createError && <p className="text-sm text-destructive">{createError}</p>}
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>{t("取消", "Cancel")}</Button>
              <Button type="submit" disabled={creating}>{creating ? t("提交中...", "Submitting…") : t("创建", "Create")}</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <div className="mb-5 grid gap-3">
        <div className="workspace-content-card border bg-card p-3 sm:p-4">
          <div className="grid gap-2">
            <Label htmlFor="memory-filter">{t("搜索", "Search")}</Label>
            <Input
              id="memory-filter"
              value={memoryFilterInput}
              onChange={handleMemoryFilterChange}
              onCompositionStart={handleMemoryFilterCompositionStart}
              onCompositionEnd={handleMemoryFilterCompositionEnd}
              placeholder={t("搜索 UUID、标题、摘要、关键词、召回时机或内容", "Search by UUID, title, summary, keywords, recall criteria, or content")}
            />
          </div>
        </div>
        <div className="workspace-content-card grid gap-3 border bg-card p-3 sm:grid-cols-[220px_minmax(0,1fr)] sm:p-4 lg:grid-cols-[220px_320px_minmax(0,1fr)]">
          <div className="grid gap-2">
            <Label>{t("类别", "Category")}</Label>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" className="justify-between">
                  <span className="truncate">{categoryFilter || t("全部类别", "All categories")}</span>
                  <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start" className="max-h-72 w-56 overflow-auto">
                <DropdownMenuItem onClick={() => updateCategoryFilter("")}>{t("全部类别", "All categories")}</DropdownMenuItem>
                {categories.map((category) => (
                  <DropdownMenuItem key={category} onClick={() => updateCategoryFilter(category)}>{category}</DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
          <div className="grid gap-2">
            <div className="flex items-center justify-between gap-2">
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="ghost" className="h-auto justify-between gap-2 px-0 py-0 text-sm font-medium leading-none">
                    {dateFieldLabel}
                    <ChevronDown className="h-3 w-3 text-muted-foreground" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start">
                  <DropdownMenuItem onClick={() => updateDateField("updated_at")}>{t("更新时间", "Updated at")}</DropdownMenuItem>
                  <DropdownMenuItem onClick={() => updateDateField("created_at")}>{t("创建时间", "Created at")}</DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
            <div className="grid grid-cols-2 gap-2">
              <Popover open={dateFromOpen} onOpenChange={setDateFromOpen}>
                <PopoverTrigger asChild>
                  <Button variant="outline" className={cn("justify-start text-left font-normal", !dateFrom && "text-muted-foreground")} aria-label={t(`${dateFieldLabel}开始日期`, `${dateFieldLabel}: start date`)}>
                    <CalendarDays className="h-4 w-4" />
                    {dateFrom || t("开始日期", "Start date")}
                  </Button>
                </PopoverTrigger>
                <PopoverContent align="start" className="min-w-[340px] p-0">
                  <Calendar
                    locale={language === "zh-CN" ? zhCN : enUS}
                    className="p-5 w-full"
                    style={{ "--cell-size": "3rem" } as CSSProperties}
                    mode="single"
                    selected={dateFrom ? new Date(`${dateFrom}T00:00:00`) : undefined}
                    onSelect={(date) => {
                      updateDateFilter("date_from", date ? dateToInputValue(date) : "")
                      setDateFromOpen(false)
                    }}
                  />
                  {dateFrom && (
                    <div className="flex justify-end border-t px-3 py-2">
                      <Button variant="ghost" size="sm" className="h-7 gap-1 text-xs text-muted-foreground hover:text-foreground" onClick={() => { updateDateFilter("date_from", ""); setDateFromOpen(false) }}>
                        <X className="h-3 w-3" />{t("清除", "Clear")}
                      </Button>
                    </div>
                  )}
                </PopoverContent>
              </Popover>
              <Popover open={dateToOpen} onOpenChange={setDateToOpen}>
                <PopoverTrigger asChild>
                  <Button variant="outline" className={cn("justify-start text-left font-normal", !dateTo && "text-muted-foreground")} aria-label={t(`${dateFieldLabel}结束日期`, `${dateFieldLabel}: end date`)}>
                    <CalendarDays className="h-4 w-4" />
                    {dateTo || t("结束日期", "End date")}
                  </Button>
                </PopoverTrigger>
                <PopoverContent align="start" className="min-w-[340px] p-0">
                  <Calendar
                    locale={language === "zh-CN" ? zhCN : enUS}
                    className="p-5 w-full"
                    style={{ "--cell-size": "3rem" } as CSSProperties}
                    mode="single"
                    selected={dateTo ? new Date(`${dateTo}T00:00:00`) : undefined}
                    onSelect={(date) => {
                      updateDateFilter("date_to", date ? dateToInputValue(date) : "")
                      setDateToOpen(false)
                    }}
                  />
                  {dateTo && (
                    <div className="flex justify-end border-t px-3 py-2">
                      <Button variant="ghost" size="sm" className="h-7 gap-1 text-xs text-muted-foreground hover:text-foreground" onClick={() => { updateDateFilter("date_to", ""); setDateToOpen(false) }}>
                        <X className="h-3 w-3" />{t("清除", "Clear")}
                      </Button>
                    </div>
                  )}
                </PopoverContent>
              </Popover>
            </div>
          </div>
          <div className="text-xs text-muted-foreground sm:col-span-2 lg:col-span-1 lg:self-end lg:text-right">
            {t(`当前页结果 ${visibleMemories.length} 条 · 第 ${page} 页`, `${visibleMemories.length} results · Page ${page}`)}
          </div>
          {(memoryFilterInput.trim() || dateFrom || dateTo) && (
            <div className="flex min-h-6 flex-wrap gap-2 sm:col-span-2 lg:col-span-3">
              {memoryFilterInput.trim() && <Badge variant="outline">{t("搜索：", "Search: ")}{memoryFilterInput.trim()}</Badge>}
              {(dateFrom || dateTo) && <Badge variant="outline">{dateFieldLabel}：{dateFrom || t("不限", "Any")} - {dateTo || t("不限", "Any")}</Badge>}
            </div>
          )}
          </div>
      </div>

      {loading ? (
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
          {Array.from({ length: 8 }).map((_, i) => <Skeleton key={i} className="workspace-content-card h-48 w-full" />)}
        </div>
      ) : error ? (
        <div className="text-center py-12">
          <p className="text-destructive mb-3">{error}</p>
          <Button variant="outline" size="sm" onClick={fetchCurrentMemories}>{t("重试", "Retry")}</Button>
        </div>
      ) : memories.length === 0 ? (
        <div className="workspace-empty"><LibraryBig aria-hidden="true" /><p>{t("暂无记忆", "No memories yet")}</p></div>
      ) : visibleMemories.length === 0 && memoryFilter ? (
        <div className="workspace-empty"><LibraryBig aria-hidden="true" /><p>{t("没有匹配的记忆", "No matching memories")}</p></div>
      ) : visibleMemories.length === 0 ? (
        <div className="workspace-empty"><LibraryBig aria-hidden="true" /><p>{t("该分类暂无记忆", "No memories in this category")}</p></div>
      ) : (
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
          {visibleMemories.map((m) => {
            const isSelected = selectedUuid === m.memory_uuid
            return (
              <div
                key={m.memory_uuid}
                className={cn(
                  "workspace-content-card group flex h-48 min-w-0 flex-col overflow-hidden border bg-card transition-[background-color,border-color,box-shadow] hover:border-primary/30 hover:shadow-md",
                  isSelected && "border-primary/70 bg-accent/20 shadow-md ring-1 ring-primary/15"
                )}
              >
                <div
                  className="flex min-h-0 flex-1 cursor-pointer flex-col gap-3 p-4"
                  onClick={() => toggleCard(m)}
                >
                  <div className="flex min-w-0 items-start gap-2">
                    <span className="min-w-0 flex-1 truncate text-sm font-semibold leading-5 text-foreground">{m.title_norm}</span>
                    <Badge variant={m.status === "active" ? "default" : "secondary"} className="shrink-0 px-1.5 py-0 text-[10px]">
                      {statusLabel[m.status] || m.status}
                    </Badge>
                  </div>
                  <p className="line-clamp-3 min-h-[3.75rem] border-l-2 border-border pl-2 text-xs leading-5 text-muted-foreground">{m.summary || t("暂无摘要", "No summary")}</p>
                  <div className="flex min-h-5 flex-wrap gap-1 overflow-hidden">
                    {m.keywords?.slice(0, 3).map((keyword) => (
                      <Badge key={keyword} variant="outline" className="max-w-24 truncate px-1.5 py-0 text-[10px] font-normal">
                        {keyword}
                      </Badge>
                    ))}
                    {m.has_open_change && (
                      <Link to={`${projectPrefix}/changes`} onClick={(e) => e.stopPropagation()}>
                        <Badge variant="outline" className="text-[10px] border-destructive text-destructive">{t("变更", "Change")}</Badge>
                      </Link>
                    )}
                  </div>
                  <div className="mt-auto flex items-center justify-between gap-2 rounded-md border bg-muted/20 px-2 py-1.5 text-[11px] text-muted-foreground">
                    <span className="flex min-w-0 items-center gap-1.5">
                      <Folder className="h-3.5 w-3.5 shrink-0 text-primary/70" />
                      <span className="truncate font-medium text-foreground/80">{m.category}</span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1.5">
                      <CalendarDays className="h-3.5 w-3.5" />
                      <span>{new Date(m.updated_at).toLocaleDateString(language, { year: "numeric", month: "2-digit", day: "2-digit" })}</span>
                    </span>
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      )}
      {(page > 1 || canGoNext) && (
        <div className="flex items-center justify-center gap-3 pt-4">
          <Button variant="outline" size="sm" onClick={() => updatePage(page - 1)} disabled={loading || page <= 1}>{t("上一页", "Previous")}</Button>
          <span className="text-xs text-muted-foreground">{t(`第 ${page} 页`, `Page ${page}`)}</span>
          <Button variant="outline" size="sm" onClick={() => updatePage(page + 1)} disabled={loading || !canGoNext}>{t("下一页", "Next")}</Button>
        </div>
      )}
      {selectedMemory && (
        <>
          <button
            type="button"
            aria-label={t("关闭编辑框", "Close editor")}
            className="fixed inset-0 z-30 cursor-default bg-black/5"
            onClick={closeSelectedMemory}
          />
          <aside className="fixed inset-y-0 right-0 z-40 w-full max-w-xl border-l bg-background shadow-xl sm:w-[520px]">
            <button
              type="button"
              aria-label={t("收回编辑框", "Dismiss editor")}
              className="absolute left-2 top-1/2 z-10 flex h-11 w-8 -translate-y-1/2 items-center justify-center rounded-md border bg-background text-muted-foreground shadow-sm hover:bg-accent sm:left-0 sm:-translate-x-full sm:rounded-l-md"
              onClick={closeSelectedMemory}
            >
              <ChevronRight className="h-4 w-4" />
            </button>
            <div key={`${selectedMemory.memory_uuid}-${isEditing}`} className="flex h-full flex-col gap-4 overflow-auto p-5">
              <div className="flex items-center justify-between gap-3">
                <h2 className="text-sm font-semibold">{isEditing ? t("记忆编辑", "Edit memory") : t("记忆详情", "Memory details")}</h2>
                <div className="flex items-center gap-2">
                  {isEditing ? (
                    <>
                      <Button type="button" variant="outline" size="sm" onClick={cancelEditing}>{t("取消", "Cancel")}</Button>
                      <Button type="button" size="sm" onClick={saveSelectedMemory}>{t("确认", "Confirm")}</Button>
                    </>
                  ) : (
                    <>
                      <Button type="button" variant="outline" size="sm" className="w-28 justify-center gap-2" onClick={copySelectedUuid}>
                        <Copy className="h-4 w-4" />
                        {copiedUuid === selectedMemory.memory_uuid ? t("已复制", "Copied") : t("复制 UUID", "Copy UUID")}
                      </Button>
                      <Button type="button" size="sm" className="w-28 justify-center gap-2" onClick={() => setIsEditing(true)}>
                        <Pencil className="h-4 w-4" />
                        {t("编辑", "Edit")}
                      </Button>
                    </>
                  )}
                </div>
              </div>
              {isEditing ? (
                <>
                  <div className="grid gap-2">
                    <Label htmlFor="memory-title">{t("标题", "Title")}</Label>
                    <Input id="memory-title" ref={titleInputRef} defaultValue={selectedMemory.title_norm} />
                  </div>
                  <div className="grid gap-2">
                    <Label htmlFor="memory-summary">{t("摘要", "Summary")}</Label>
                    <textarea
                      id="memory-summary"
                      ref={summaryInputRef}
                      defaultValue={selectedMemory.summary || ""}
                      className="min-h-24 w-full rounded-md border border-input bg-transparent px-3 py-2 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    />
                  </div>
                  <div className="grid gap-2">
                    <Label htmlFor="memory-recall-when">{t("召回时机", "When to recall")}</Label>
                    <textarea
                      id="memory-recall-when"
                      ref={recallWhenInputRef}
                      defaultValue={selectedMemory.recall_when || ""}
                      className="min-h-20 w-full rounded-md border border-input bg-transparent px-3 py-2 text-sm shadow-sm focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    />
                  </div>
                  <div className="grid gap-2">
                    <div className="flex items-center justify-between gap-2">
                      <Label htmlFor="memory-keywords">{t("关键词", "Keywords")}</Label>
                      <Button
                        type="button"
                        size="icon"
                        variant="outline"
                        onClick={keywordInputOpen ? addKeyword : () => {
                          setKeywordInputOpen(true)
                          setKeywordError("")
                        }}
                      >
                        <Plus className="h-4 w-4" />
                      </Button>
                    </div>
                    {keywordInputOpen && (
                      <Input
                        id="memory-keywords"
                        autoFocus
                        value={keywordDraft}
                        onChange={(event) => {
                          setKeywordDraft(event.target.value)
                          setKeywordError("")
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault()
                            addKeyword()
                          }
                        }}
                        placeholder={t("输入关键词后按 Enter", "Enter a keyword and press Enter")}
                      />
                    )}
                    {keywordError && <p className="text-xs text-destructive">{keywordError}</p>}
                    <div className="flex min-h-8 flex-wrap gap-2">
                      {editorKeywords.map((keyword) => (
                        <Badge key={keyword} variant="outline" className="gap-1 py-1 pr-1">
                          <span>{keyword}</span>
                          <button
                            type="button"
                            className="rounded-sm p-0.5 hover:bg-accent"
                            onClick={() => removeKeyword(keyword)}
                          >
                            <Minus className="h-3 w-3" />
                          </button>
                        </Badge>
                      ))}
                    </div>
                  </div>
                  <div className="flex min-h-0 flex-1 flex-col gap-2">
                    <Label htmlFor="memory-content">{t("内容", "Content")}</Label>
                    <MemoryContentEditor readOnly={false} value={contentDraft} onChange={setContentDraft} />
                  </div>
                </>
              ) : (
                <>
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t("标题", "Title")}</p>
                    <p className="text-sm font-medium text-foreground">{selectedMemory.title_norm}</p>
                  </div>
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t("摘要", "Summary")}</p>
                    <p className="whitespace-pre-wrap break-words text-sm leading-6 text-foreground">{selectedMemory.summary || t("暂无摘要", "No summary")}</p>
                  </div>
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t("召回时机", "When to recall")}</p>
                    <p className="whitespace-pre-wrap break-words text-sm leading-6 text-foreground">{selectedMemory.recall_when || t("未填写", "Not provided")}</p>
                  </div>
                  <div className="space-y-2">
                    <p className="text-xs text-muted-foreground">{t("关键词", "Keywords")}</p>
                    <div className="flex min-h-8 flex-wrap gap-2">
                      {(selectedMemory.keywords || []).map((keyword) => (
                        <Badge key={keyword} variant="outline">{keyword}</Badge>
                      ))}
                      {(!selectedMemory.keywords || selectedMemory.keywords.length === 0) && (
                        <span className="text-sm text-muted-foreground">{t("暂无关键词", "No keywords")}</span>
                      )}
                    </div>
                  </div>
                  <div className="flex min-h-0 flex-1 flex-col gap-2">
                    <p className="text-xs text-muted-foreground">{t("内容", "Content")}</p>
                    <div className="min-h-64 flex-1 overflow-auto rounded-md border bg-muted/20 p-3 text-sm leading-6 text-foreground">
                      <div className="whitespace-pre-wrap break-words">{selectedMemory.content || t("暂无内容", "No content")}</div>
                    </div>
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
