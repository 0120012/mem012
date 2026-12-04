import { useState, useEffect, useCallback, useRef } from "react"
import { api, type GraphStatus, type GraphOverviewRelation, type NeighborMemory, type NeighborRelation, type SuggestedRelation } from "@/api/client"
import { useAuth } from "@/auth/AuthContext"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { RelationInventoryDialog } from "@/components/RelationInventoryDialog"
import { cn } from "@/lib/utils"
import {
  ReactFlow, Background, Controls, useNodes, useEdges, useViewport, useNodesState, useEdgesState,
  type Node, type Edge, Position, Handle, type NodeProps, type Connection, ConnectionMode,
  BaseEdge, EdgeLabelRenderer, type EdgeProps, MarkerType,
} from "@xyflow/react"
import "@xyflow/react/dist/style.css"
import { AlertTriangle, CheckCircle, Plus, Trash2, RefreshCw, Search, GitBranch, ArrowLeft } from "lucide-react"

const oppositeSide = {
  [Position.Top]: Position.Bottom,
  [Position.Bottom]: Position.Top,
  [Position.Left]: Position.Right,
  [Position.Right]: Position.Left,
}

const categoryPalette: Record<string, { bubble: string; hull: string; handle: string }> = {
  project: { bubble: "bg-blue-400 shadow-blue-400/40", hull: "border-blue-200/25 bg-blue-300/[0.045]", handle: "!bg-blue-200/70" },
  ops: { bubble: "bg-orange-400 shadow-orange-400/40", hull: "border-orange-200/25 bg-orange-300/[0.045]", handle: "!bg-orange-200/70" },
  vw: { bubble: "bg-amber-400 shadow-amber-400/40", hull: "border-amber-200/25 bg-amber-300/[0.045]", handle: "!bg-amber-200/70" },
  core: { bubble: "bg-pink-400 shadow-pink-400/40", hull: "border-pink-200/25 bg-pink-300/[0.045]", handle: "!bg-pink-200/70" },
  book: { bubble: "bg-emerald-400 shadow-emerald-400/40", hull: "border-emerald-200/25 bg-emerald-300/[0.045]", handle: "!bg-emerald-200/70" },
  game: { bubble: "bg-teal-400 shadow-teal-400/40", hull: "border-teal-200/25 bg-teal-300/[0.045]", handle: "!bg-teal-200/70" },
  news: { bubble: "bg-orange-300 shadow-orange-300/40", hull: "border-orange-100/25 bg-orange-200/[0.045]", handle: "!bg-orange-100/70" },
  github: { bubble: "bg-violet-400 shadow-violet-400/40", hull: "border-violet-200/25 bg-violet-300/[0.045]", handle: "!bg-violet-200/70" },
  init: { bubble: "bg-slate-300 shadow-slate-300/30", hull: "border-slate-200/25 bg-slate-200/[0.045]", handle: "!bg-slate-200/70" },
}

// What：以记忆为中心布置一跳邻居，并为同一对节点的多条边分配偏移。
// Why：反向边的局部法线相反，需要修正偏移符号才能把双向关系分开。
function radialLayout(centerUuid: string, centerTitle: string, centerCategory: string, neighbors: NeighborRelation[]): { nodes: Node[]; edges: Edge[] } {
  const groups = new Map<string, NeighborRelation[]>()
  for (const relation of neighbors) {
    const uuid = relation.memory.memory_uuid
    const group = groups.get(uuid) ?? []
    group.push(relation)
    groups.set(uuid, group)
  }
  const radius = Math.max(300, groups.size * 250 / (2 * Math.PI))
  const nodes: Node[] = [{ id: centerUuid, type: "memoryNode", position: { x: 0, y: 0 }, data: { label: centerTitle, category: centerCategory, isCenter: true } }]
  const edges: Edge[] = []
  Array.from(groups).forEach(([uuid, group], index) => {
    const angle = (2 * Math.PI * index) / groups.size - Math.PI / 2
    const { memory } = group[0]
    const xOffset = radius * Math.cos(angle)
    const yOffset = radius * Math.sin(angle)
    const centerSide = Math.abs(xOffset) > Math.abs(yOffset)
      ? (xOffset > 0 ? Position.Right : Position.Left)
      : (yOffset > 0 ? Position.Bottom : Position.Top)
    const neighborSide = oppositeSide[centerSide]
    nodes.push({ id: uuid, type: "memoryNode", position: { x: xOffset, y: yOffset }, data: { label: memory.title_norm, category: memory.category, isCenter: false } })
    group.forEach((relation, lane) => {
      const outgoing = relation.direction === "outgoing"
      const offset = (lane - (group.length - 1) / 2) * 56 * (outgoing ? 1 : -1)
      edges.push({
        id: relation.relation_uuid,
        source: outgoing ? centerUuid : uuid,
        target: outgoing ? uuid : centerUuid,
        sourceHandle: outgoing ? centerSide : neighborSide,
        targetHandle: outgoing ? neighborSide : centerSide,
        type: "labeledEdge",
        markerEnd: { type: MarkerType.ArrowClosed, color: "currentColor" },
        data: { relation_type: relation.relation_type, weight: relation.weight, offset },
      })
    })
  })
  return { nodes, edges }
}

// What：按连通组排列有关系的记忆，将孤立记忆放在独立网格。
// Why：固定卡片间距并省略总览线标签，避免大图遮住标题和关系方向。
function overviewLayout(memories: NeighborMemory[], relations: GraphOverviewRelation[]): { nodes: Node[]; edges: Edge[] } {
  const groups = new Map<string, NeighborMemory[]>()
  for (const memory of memories) {
    const group = groups.get(memory.category) ?? []
    group.push(memory)
    groups.set(memory.category, group)
  }
  const positions = new Map<string, { x: number; y: number }>()
  const categories = Array.from(groups)
  const clusterRadius = Math.max(420, Math.sqrt(memories.length) * 55)
  categories.forEach(([, group], clusterIndex) => {
    const clusterAngle = (Math.PI * 2 * clusterIndex) / categories.length - Math.PI / 2
    const centerX = Math.cos(clusterAngle) * clusterRadius
    const centerY = Math.sin(clusterAngle) * clusterRadius
    group.forEach((memory, index) => {
      const angle = index * 2.4
      const radius = 24 * Math.sqrt(index)
      positions.set(memory.memory_uuid, {
        x: centerX + Math.cos(angle) * radius,
        y: centerY + Math.sin(angle) * radius,
      })
    })
  })
  const nodes = memories.map((memory) => {
    const position = positions.get(memory.memory_uuid) ?? { x: 0, y: 0 }
    return { id: memory.memory_uuid, type: "memoryNode", position, data: { label: memory.title_norm, category: memory.category, isCenter: false } }
  })
  const edges = relations.map((relation) => ({
    id: relation.relation_uuid,
    source: relation.from_memory_uuid,
    target: relation.to_memory_uuid,
    sourceHandle: Position.Bottom,
    targetHandle: Position.Top,
    type: "default",
    markerEnd: { type: MarkerType.ArrowClosed, color: "#8f849f" },
    style: { stroke: "#8f849f", strokeWidth: 1 + Math.min(relation.weight ?? 0, 100) / 250 },
    data: { relation_type: relation.relation_type, weight: relation.weight, note: relation.note, relation_uuid: relation.relation_uuid },
  }))
  return { nodes, edges }
}

// ---- Custom Node ----
type MemoryNodeData = { label: string; category: string; isCenter: boolean }
function MemoryNode({ id, data, selected }: NodeProps) {
  const d = data as unknown as MemoryNodeData
  const allNodes = useNodes()
  const edges = useEdges()
  const { zoom } = useViewport()
  const palette = categoryPalette[d.category.toLowerCase()] ?? categoryPalette.github
  const degree = edges.filter((edge) => edge.source === id || edge.target === id).length
  const bubbleSize = d.isCenter ? "size-16" : degree >= 6 ? "size-14" : degree >= 3 ? "size-11" : "size-8"
  const showLabel = zoom > 0.7 || selected || degree >= 6
  const cluster = allNodes.filter((node) => (node.data as unknown as MemoryNodeData).category === d.category)
  const isClusterAnchor = cluster[0]?.id === id
  const left = Math.min(...cluster.map((node) => node.position.x))
  const top = Math.min(...cluster.map((node) => node.position.y))
  const right = Math.max(...cluster.map((node) => node.position.x + (node.width ?? 150)))
  const bottom = Math.max(...cluster.map((node) => node.position.y + (node.height ?? 76)))
  return (
    <div className={cn("group relative flex max-w-[150px] cursor-pointer flex-col items-center text-center", selected && "z-10")}>
      {isClusterAnchor && <div aria-hidden="true" style={{ left: left - cluster[0].position.x - 34, top: top - cluster[0].position.y - 28, width: right - left + 68, height: bottom - top + 56 }} className={cn("pointer-events-none absolute rounded-[45%_55%_58%_42%/48%_42%_58%_52%] border", palette.hull)} />}
      <span title={d.label} className={cn(
        "relative z-10 rounded-full border border-white/20 shadow-[0_0_24px] transition-transform motion-safe:group-hover:scale-110",
        bubbleSize, palette.bubble,
        selected && "ring-2 ring-white ring-offset-4 ring-offset-[#111]"
      )} />
      <div className={cn("relative z-10 mt-2 max-w-full truncate text-[11px] font-medium leading-4 text-white/80 transition-opacity", !showLabel && "opacity-0 group-hover:opacity-100")}>
        <span title={d.label}>{d.label}</span>
      </div>
      <div className={cn("relative z-10 max-w-full truncate text-[9px] uppercase tracking-wide text-white/40 transition-opacity", !showLabel && "opacity-0 group-hover:opacity-100")}>{d.category}</div>
      {Object.values(Position).map((side) => (
        <Handle key={side} id={side} type="source" position={side} className={cn("!size-1.5 !border-0", palette.handle)} />
      ))}
    </div>
  )
}

// What：按边的偏移计算二次贝塞尔曲线，并把标签落在曲线中点上。
// Why：同一对记忆可以有多条有向关系，标签随各自曲线偏移才能逐条辨认。
function LabeledEdge({ id, sourceX, sourceY, targetX, targetY, markerEnd, data }: EdgeProps) {
  const relation = data as { relation_type?: string; weight?: number | null; offset?: number } | undefined
  const deltaX = targetX - sourceX
  const deltaY = targetY - sourceY
  const length = Math.hypot(deltaX, deltaY) || 1
  const offset = relation?.offset ?? 0
  const midpointX = (sourceX + targetX) / 2
  const midpointY = (sourceY + targetY) / 2
  const labelX = midpointX - deltaY / length * offset
  const labelY = midpointY + deltaX / length * offset
  const edgePath = `M ${sourceX},${sourceY} Q ${2 * labelX - midpointX},${2 * labelY - midpointY} ${targetX},${targetY}`
  return (
    <>
      <BaseEdge id={id} path={edgePath} markerEnd={markerEnd} className="!stroke-[#8f849f]/55" style={{ strokeWidth: 1 + Math.min(relation?.weight ?? 0, 100) / 250 }} />
      <EdgeLabelRenderer>
        <div style={{ position: "absolute", transform: `translate(-50%, -50%) translate(${labelX}px,${labelY}px)` }} className="pointer-events-none">
          <div className="flex items-center gap-1 rounded-full border border-white/10 bg-[#19171d]/90 px-2 py-1 text-[10px] font-medium text-white/65 shadow-sm">
            <span>{relation?.relation_type}</span>
            {relation?.weight != null && <span className="text-white/40">{relation.weight}</span>}
          </div>
        </div>
      </EdgeLabelRenderer>
    </>
  )
}

const nodeTypes = { memoryNode: MemoryNode }
const edgeTypes = { labeledEdge: LabeledEdge }

// What：在关系总览和一跳图之间切换，并提供独立的 AGE 投影重建入口。
// Why：浏览读取 PostgreSQL 中的当前工作态，AGE 投影过期时也能继续查看关系。
export function GraphPage() {
  const { activeProject } = useAuth()
  const [status, setStatus] = useState<GraphStatus | null>(null)
  const [statusLoading, setStatusLoading] = useState(true)
  const [rebuilding, setRebuilding] = useState(false)
  const [showInventory, setShowInventory] = useState(false)
  const browseRequest = useRef(0)

  const [searchUuid, setSearchUuid] = useState("")
  const [center, setCenter] = useState<{ uuid: string; title: string; category: string } | null>(null)
  const [neighbors, setNeighbors] = useState<NeighborRelation[]>([])
  const [selectedDetail, setSelectedDetail] = useState<{ summary: string | null; status: string; updated_at?: string; keywords?: string[] } | null>(null)
  const [selectedDetailLoading, setSelectedDetailLoading] = useState(false)
  const [selectedDetailError, setSelectedDetailError] = useState("")
  const [overviewRels, setOverviewRels] = useState<GraphOverviewRelation[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState("")
  const [pendingMsg, setPendingMsg] = useState("")

  const [nodes, setNodes, onNodesChange] = useNodesState<Node>([])
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([])

  useEffect(() => {
    if (!center) {
      setSelectedDetail(null)
      setSelectedDetailLoading(false)
      setSelectedDetailError("")
      return
    }
    let current = true
    setSelectedDetail(null)
    setSelectedDetailLoading(true)
    setSelectedDetailError("")
    void (async () => {
      for (let offset = 0; ; offset += 100) {
        const memories = await api.memories.list({ limit: 100, offset, category: center.category })
        const memory = memories.find((item) => item.memory_uuid === center.uuid)
        if (memory) {
          if (current) setSelectedDetail({ summary: memory.summary, status: memory.status, updated_at: memory.updated_at, keywords: memory.keywords })
          return
        }
        if (memories.length < 100) break
      }
      if (current) setSelectedDetailError("Memory not found")
    })().catch(() => { if (current) setSelectedDetailError("Failed to load memory details") })
      .finally(() => { if (current) setSelectedDetailLoading(false) })
    return () => { current = false }
  }, [center?.uuid])

  // ---- Edit dialog ----
  const [editRel, setEditRel] = useState<NeighborRelation | null>(null)
  const [showEdit, setShowEdit] = useState(false)
  const [formType, setFormType] = useState("related_to")
  const [formWeight, setFormWeight] = useState("")
  const [formNote, setFormNote] = useState("")
  const [formLoading, setFormLoading] = useState(false)
  const [formError, setFormError] = useState("")

  // ---- Add dialog ----
  const [showAdd, setShowAdd] = useState(false)
  const [addTo, setAddTo] = useState("")
  const [addWeight, setAddWeight] = useState("")
  const [addNote, setAddNote] = useState("")
  const [addError, setAddError] = useState("")

  // ---- Dialogs ----
  const [showSuggest, setShowSuggest] = useState(false)
  const [suggestions, setSuggestions] = useState<SuggestedRelation[]>([])
  const [suggestLoading, setSuggestLoading] = useState(false)

  // ---- Fetch Status ----
  const fetchStatus = useCallback(async () => {
    try { setStatus(await api.graph.status()) } catch { setStatus(null) }
    setStatusLoading(false)
  }, [])

  // Why：页面默认态要直接展示图谱，不能把 UUID 查询作为进入图谱的前置条件。
  const loadOverview = useCallback(async () => {
    const request = ++browseRequest.current
    setLoading(true)
    setError("")
    try {
      const res = await api.graph.overview()
      if (request !== browseRequest.current) return
      const layout = overviewLayout(res.nodes || [], res.relations || [])
      setCenter(null)
      setNeighbors([])
      setOverviewRels(res.relations || [])
      setNodes(layout.nodes)
      setEdges(layout.edges)
    } catch (e) {
      if (request !== browseRequest.current) return
      setError(e instanceof Error ? e.message : "加载失败")
      setNodes([])
      setEdges([])
    }
    setLoading(false)
  }, [setNodes, setEdges])

  useEffect(() => {
    void Promise.resolve().then(() => Promise.all([fetchStatus(), loadOverview()]))
  }, [activeProject, fetchStatus, loadOverview])

  // ---- Load Memory ----
  const loadMemory = useCallback(async (uuid: string) => {
    if (!uuid.trim()) return
    const request = ++browseRequest.current
    setLoading(true)
    setError("")
    try {
      const res = await api.graph.neighbors(uuid.trim())
      if (request !== browseRequest.current) return
      setNeighbors(res.neighbors || [])
      const c = { uuid: res.memory_uuid, title: res.memory.title_norm, category: res.memory.category }
      setCenter(c)
      const layout = radialLayout(res.memory_uuid, c.title, c.category, res.neighbors || [])
      setNodes(layout.nodes)
      setEdges(layout.edges)
    } catch (e) {
      if (request !== browseRequest.current) return
      setError(e instanceof Error ? e.message : "加载失败")
      setNodes([])
      setEdges([])
    }
    setLoading(false)
  }, [setNodes, setEdges])

  const rebuildGraph = useCallback(async () => {
    setRebuilding(true)
    try {
      await api.graph.rebuild()
      await fetchStatus()
    } catch (e) {
      setError(e instanceof Error ? e.message : "重建失败")
    }
    setRebuilding(false)
  }, [fetchStatus])

  // ---- Node/Edge clicks ----
  const onNodeClick = useCallback((_: React.MouseEvent, node: Node) => {
    const data = node.data as unknown as MemoryNodeData
    const connected = edges.filter((edge) => edge.source === node.id || edge.target === node.id)
    setNeighbors(connected.flatMap((edge) => {
      const neighborId = edge.source === node.id ? edge.target : edge.source
      const neighbor = nodes.find((candidate) => candidate.id === neighborId)
      if (!neighbor) return []
      const neighborData = neighbor.data as unknown as MemoryNodeData
      const relation = edge.data as { relation_type?: string; weight?: number | null; note?: string | null } | undefined
      return [{ relation_uuid: edge.id, direction: edge.source === node.id ? "outgoing" as const : "incoming" as const, relation_type: relation?.relation_type ?? "related", weight: relation?.weight ?? null, note: relation?.note ?? null, memory: { memory_uuid: neighbor.id, category: neighborData.category, title_norm: neighborData.label, summary: null, status: "active" } }]
    }))
    setCenter({ uuid: node.id, title: data.label, category: data.category })
  }, [edges, nodes])

  const onEdgeClick = useCallback((_: React.MouseEvent, edge: Edge) => {
    // neighbor 模式：从 neighbors 查找
    const nRel = neighbors.find(r => r.relation_uuid === edge.id)
    if (nRel) {
      setEditRel(nRel)
      setFormType(nRel.relation_type)
      setFormWeight(nRel.weight != null ? String(nRel.weight) : "")
      setFormNote(nRel.note || "")
      setFormError("")
      setShowEdit(true)
      return
    }
    // overview 模式：从 overviewRels 查找
    const oRel = overviewRels.find(r => r.relation_uuid === edge.id)
    if (oRel) {
      // 构造一个 NeighborRelation 风格的 editRel 供 dialog 使用
      const mock: NeighborRelation = {
        relation_uuid: oRel.relation_uuid,
        direction: "outgoing",
        relation_type: oRel.relation_type,
        weight: oRel.weight,
        note: oRel.note,
        memory: { memory_uuid: oRel.to_memory_uuid, category: "", title_norm: "", summary: "", status: "" },
      }
      setEditRel(mock)
      setFormType(oRel.relation_type)
      setFormWeight(oRel.weight != null ? String(oRel.weight) : "")
      setFormNote(oRel.note || "")
      setFormError("")
      setShowEdit(true)
    }
  }, [neighbors, overviewRels])

  // ---- Update relation ----
  const handleUpdate = async () => {
    if (!editRel) return
    const w = formWeight.trim() ? Number(formWeight) : undefined
    const body: Record<string, unknown> = {}
    if (formType !== editRel.relation_type) body.relation_type = formType
    if (w !== undefined && w !== (editRel.weight ?? undefined)) body.weight = w
    if ((formNote || "") !== (editRel.note || "")) body.note = formNote || ""
    if (Object.keys(body).length === 0) { setFormError("至少修改一个字段"); return }
    setFormLoading(true)
    try { await api.graph.updateRelation(editRel.relation_uuid, body); setShowEdit(false); setPendingMsg("Change pending review"); await fetchStatus(); if (center) loadMemory(center.uuid); else loadOverview() }
    catch (e) { setFormError(e instanceof Error ? e.message : "操作失败") }
    setFormLoading(false)
  }

  const handleDelete = async () => {
    if (!editRel || !confirm("确认删除？")) return
    setFormLoading(true)
    try { await api.graph.deleteRelation(editRel.relation_uuid); setShowEdit(false); setPendingMsg("Change pending review"); await fetchStatus(); if (center) loadMemory(center.uuid); else loadOverview() }
    catch (e) { setFormError(e instanceof Error ? e.message : "删除失败") }
    setFormLoading(false)
  }

  // What：用拖线或 UUID 表单创建默认相关边，成功后刷新当前图谱视图。
  // Why：共用写入入口可使两种操作都带上服务端的审批记录。
  const handleAdd = async (connection?: Connection) => {
    if (formLoading) return
    const from = connection?.source ?? center?.uuid
    const to = connection?.target ?? addTo.trim()
    const reportError = connection ? setError : setAddError
    if (!from || !to) { reportError("目标 UUID 不能为空"); return }
    if (from === to) { reportError("不能连接同一条记忆"); return }
    const weight = !connection && addWeight.trim() ? Number(addWeight) : undefined
    const note = connection ? undefined : addNote.trim() || undefined
    reportError("")
    setFormLoading(true)
    try {
      await api.graph.addRelation({ from_memory_uuid: from, to_memory_uuid: to, relation_type: "related_to", weight, note })
      setShowAdd(false)
      setPendingMsg("Change pending review")
      await Promise.all([fetchStatus(), center ? loadMemory(center.uuid) : loadOverview()])
    } catch (error) {
      reportError(error instanceof Error ? error.message : "操作失败")
    } finally {
      setFormLoading(false)
    }
  }

  // ---- Suggestions ----
  const loadSuggestions = async () => {
    if (!center) return
    setSuggestLoading(true)
    try { setSuggestions(await api.graph.suggest(center.uuid) || []) } catch { setSuggestions([]) }
    setSuggestLoading(false)
    setShowSuggest(true)
  }

  const handleAddSuggestion = async (s: SuggestedRelation) => {
    setFormLoading(true)
    try { await api.graph.addRelation({ from_memory_uuid: s.from_memory_uuid, to_memory_uuid: s.to_memory_uuid, relation_type: s.relation_type, ...(s.weight != null ? { weight: s.weight } : {}), ...(s.note ? { note: s.note } : {}) }); setPendingMsg("Change pending review"); await fetchStatus(); if (center) loadMemory(center.uuid); setShowSuggest(false) }
    catch (e) { setError(e instanceof Error ? e.message : "操作失败") }
    setFormLoading(false)
  }

  return (
    <div className="absolute inset-0 top-0 flex flex-col">
      {/* ===== Top Toolbar ===== */}
      <div className="h-12 flex items-center gap-3 px-4 border-b bg-card text-xs shrink-0">
        {statusLoading ? null : status ? (
          <div className="flex items-center gap-3">
            {status.dirty ? (
              <Badge variant="outline" className="text-xs border-destructive text-destructive gap-1"><AlertTriangle className="h-3 w-3" />AGE 投影待重建</Badge>
            ) : (
              <Badge variant="outline" className="text-xs text-muted-foreground gap-1"><CheckCircle className="h-3 w-3" />Clean</Badge>
            )}
            <span className="text-muted-foreground">{status.memory_count} memories</span>
            <span className="text-muted-foreground">{status.relation_count} relations</span>
            <span className="text-muted-foreground hidden sm:inline">{new Date(status.updated_at).toLocaleString("zh-CN")}</span>
            {status.dirty && (
              <Button size="sm" className="h-6 text-xs" disabled={rebuilding} onClick={rebuildGraph}>
                <RefreshCw className={cn("h-3 w-3 mr-1", rebuilding && "animate-spin")} />重建 AGE
              </Button>
            )}
          </div>
        ) : null}
        <div className="flex-1" />
        <Button size="sm" variant="outline" className="h-7 text-xs" onClick={() => setShowInventory(true)}>关系盘点</Button>
        {center && (
          <Button size="sm" variant="ghost" className="h-7 text-xs" onClick={loadOverview}><ArrowLeft className="h-3 w-3 mr-1" />返回总览</Button>
        )}
        <div className="flex items-center gap-2">
          <Input className="h-7 w-52 text-xs" placeholder="Memory UUID" value={searchUuid} onChange={(e) => setSearchUuid(e.target.value)} onKeyDown={(e) => e.key === "Enter" && loadMemory(searchUuid)} />
          <Button size="sm" className="h-7 text-xs" onClick={() => loadMemory(searchUuid)} disabled={loading}><Search className="h-3 w-3 mr-1" />查询</Button>
          {center && (
            <>
              <Button size="sm" variant="outline" className="h-7 text-xs" onClick={() => { setShowAdd(true); setAddTo(""); setAddWeight(""); setAddNote(""); setAddError("") }}><Plus className="h-3 w-3 mr-1" />Add</Button>
              <Button size="sm" variant="outline" className="h-7 text-xs" onClick={loadSuggestions} disabled={formLoading}>Suggest</Button>
            </>
          )}
        </div>
        {pendingMsg && (
          <span className="text-destructive hidden sm:inline">{pendingMsg}</span>
        )}
      </div>

      {/* ===== Graph Canvas ===== */}
      <div className="relative min-h-0 flex-1 bg-[#111114]">
        <div className={cn("absolute inset-0", center && "right-[min(320px,42vw)]")}>
        <ReactFlow
          key={`${center?.uuid ?? "overview"}-${nodes.length}`}
          className="[&_.react-flow__node]:!bg-transparent"
          nodes={nodes}
          edges={edges}
          onNodesChange={onNodesChange}
          onEdgesChange={onEdgesChange}
          onConnect={handleAdd}
          connectionMode={ConnectionMode.Loose}
          onNodeClick={onNodeClick}
          onEdgeClick={onEdgeClick}
          nodeTypes={nodeTypes}
          edgeTypes={edgeTypes}
          fitView
          fitViewOptions={{ padding: 0.4 }}
          minZoom={0.15}
          maxZoom={2}
          proOptions={{ hideAttribution: true }}
        >
          <Background color="#35353d" gap={32} size={0.8} />
          <Controls className="!bg-card !border !rounded-md !shadow-sm [&>button]:!border-border [&>button]:!bg-card [&>button]:!text-foreground [&>button:hover]:!bg-accent" />
        </ReactFlow>
        </div>

        {error && !loading && (
          <div className="absolute top-3 right-3 max-w-md rounded-md border bg-card px-3 py-2 text-xs text-destructive shadow-sm">
            {error}
          </div>
        )}

        {/* Empty state */}
        {!loading && !error && nodes.length === 0 && (
          <div className="absolute inset-0 flex items-center justify-center pointer-events-none">
            <div className="text-center space-y-2">
              <GitBranch className="h-10 w-10 text-muted-foreground/30 mx-auto" />
              <p className="text-sm text-muted-foreground">
                {!center ? "暂无图谱数据" : "该 Memory 没有邻居关系"}
              </p>
            </div>
          </div>
        )}

        {/* Loading overlay */}
        {loading && (
          <div className="absolute inset-0 flex items-center justify-center bg-background/50">
            <RefreshCw className="h-6 w-6 animate-spin text-muted-foreground" />
          </div>
        )}

        {/* Selected memory details */}
        {center && (
          <aside className="absolute inset-y-0 right-0 z-20 flex w-[min(320px,42vw)] flex-col border-l border-white/10 bg-[#17171a]/95 text-white shadow-2xl backdrop-blur">
            <header className="flex items-start justify-between gap-3 border-b border-white/10 p-5">
              <div className="min-w-0"><div className="mb-2 text-[10px] uppercase tracking-[0.18em] text-white/45">{center.category}</div><h2 className="text-lg font-semibold leading-6">{center.title}</h2></div>
              <button type="button" aria-label="返回总览" onClick={loadOverview} className="rounded p-1 text-xl leading-none text-white/50 hover:bg-white/10 hover:text-white">×</button>
            </header>
            <div className="space-y-5 overflow-y-auto p-5">
              <div><div className="mb-2 text-xs text-white/45">Summary</div><p className="whitespace-pre-wrap text-sm leading-6 text-white/80">{selectedDetail ? selectedDetail.summary || "No summary available." : selectedDetailError || (selectedDetailLoading ? "Loading memory details…" : "Memory details unavailable")}</p></div>
              <div className="grid grid-cols-2 gap-y-3 text-xs"><div className="text-white/45">Source</div><div className="text-white/75">未记录</div><div className="text-white/45">Status</div><div className="text-white/75">{selectedDetail?.status ?? (selectedDetailError ? "Unavailable" : "Loading")}</div><div className="text-white/45">Updated</div><div className="text-white/75">{selectedDetail?.updated_at ? new Date(selectedDetail.updated_at).toLocaleDateString("zh-CN") : "—"}</div></div>
              <div><div className="mb-2 text-xs text-white/45">Tags</div><div className="flex flex-wrap gap-1.5">{selectedDetail?.keywords?.length ? selectedDetail.keywords.map((keyword) => <span key={keyword} className="rounded-full border border-white/10 bg-white/5 px-2 py-1 text-[10px] text-white/70">{keyword}</span>) : <span className="text-xs text-white/40">{selectedDetailError || (selectedDetailLoading ? "Loading tags…" : "No tags")}</span>}</div></div>
              <div><div className="mb-2 text-xs text-white/45">Memory UUID</div><div className="break-all font-mono text-[10px] text-white/70">{center.uuid}</div></div>
              <div><div className="mb-3 text-xs text-white/45">Connections <span className="ml-1 text-white/70">{neighbors.length}</span></div><div className="space-y-1">
                {neighbors.slice(0, 20).map((relation) => <div key={relation.relation_uuid} className="rounded-md px-2 py-2 hover:bg-white/5"><div className="text-sm leading-5">{relation.memory.title_norm}</div><div className="mt-1 text-[10px] text-white/40">{relation.direction === "incoming" ? "Incoming" : "Outgoing"} · {relation.relation_type}</div></div>)}
              </div></div>
            </div>
          </aside>
        )}
      </div>

      {/* ===== Edit Relation Dialog ===== */}
      {showInventory && <RelationInventoryDialog key={activeProject?.project_id} onClose={() => setShowInventory(false)} />}
      {showEdit && editRel && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" onClick={() => setShowEdit(false)}>
          <div className="bg-card border rounded-lg shadow-lg w-80 p-4 space-y-3" onClick={(e) => e.stopPropagation()}>
            <p className="text-sm font-semibold">编辑关系</p>
            <p className="text-xs text-muted-foreground">{editRel.memory.title_norm || editRel.memory.memory_uuid}</p>
            <div className="space-y-2">
              <Label className="text-xs">关系类型</Label>
              {editRel.relation_type === "related_to" || editRel.relation_type === "depends_on" ? (
                <select className="flex h-7 w-full rounded-md border bg-background px-2 text-xs" value={formType} onChange={(e) => setFormType(e.target.value)}>
                  <option value="related_to">related_to</option>
                  <option value="depends_on">depends_on</option>
                </select>
              ) : <p className="text-xs">{editRel.relation_type}</p>}
              <Label className="text-xs">Weight</Label>
              <Input className="h-7 text-xs" type="number" min={0} max={100} value={formWeight} onChange={(e) => setFormWeight(e.target.value)} />
              <Label className="text-xs">Note</Label>
              <Input className="h-7 text-xs" value={formNote} onChange={(e) => setFormNote(e.target.value)} />
              {formError && <p className="text-xs text-destructive">{formError}</p>}
            </div>
            <div className="flex gap-2">
              <Button size="sm" className="flex-1 text-xs" onClick={handleUpdate} disabled={formLoading}>更新</Button>
              <Button size="sm" variant="destructive" className="text-xs" onClick={handleDelete} disabled={formLoading}><Trash2 className="h-3 w-3" /></Button>
              <Button size="sm" variant="ghost" className="text-xs" onClick={() => setShowEdit(false)}>取消</Button>
            </div>
          </div>
        </div>
      )}

      {/* ===== Add Relation Dialog ===== */}
      {showAdd && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" onClick={() => setShowAdd(false)}>
          <div className="bg-card border rounded-lg shadow-lg w-80 p-4 space-y-3" onClick={(e) => e.stopPropagation()}>
            <p className="text-sm font-semibold">新增关系</p>
            <div className="space-y-2">
              <Label className="text-xs">From</Label>
              <Input className="h-7 text-xs" value={center?.uuid || ""} disabled />
              <Label className="text-xs">To UUID</Label>
              <Input className="h-7 text-xs" value={addTo} onChange={(e) => setAddTo(e.target.value)} placeholder="目标 UUID" />
              <Label className="text-xs">Weight</Label>
              <Input className="h-7 text-xs" type="number" min={0} max={100} value={addWeight} onChange={(e) => setAddWeight(e.target.value)} />
              <Label className="text-xs">Note</Label>
              <Input className="h-7 text-xs" value={addNote} onChange={(e) => setAddNote(e.target.value)} />
              {addError && <p className="text-xs text-destructive">{addError}</p>}
            </div>
            <div className="flex gap-2">
              <Button size="sm" className="flex-1 text-xs" onClick={() => void handleAdd()} disabled={formLoading}>创建</Button>
              <Button size="sm" variant="ghost" className="text-xs" onClick={() => setShowAdd(false)}>取消</Button>
            </div>
          </div>
        </div>
      )}

      {/* ===== Suggestions Dialog ===== */}
      {showSuggest && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" onClick={() => setShowSuggest(false)}>
          <div className="bg-card border rounded-lg shadow-lg w-96 max-h-[70vh] overflow-y-auto p-4 space-y-3" onClick={(e) => e.stopPropagation()}>
            <p className="text-sm font-semibold">Suggested Relations</p>
            {suggestLoading ? <p className="text-xs text-muted-foreground">加载中...</p> : suggestions.length === 0 ? <p className="text-xs text-muted-foreground">暂无候选</p> : (
              <div className="space-y-1">
                {suggestions.map((s, i) => (
                  <div key={i} className="flex items-center gap-2 text-xs p-2 rounded border">
                    <div className="flex-1 min-w-0">
                      <div className="font-medium truncate">{s.candidate.title_norm}</div>
                      <div className="text-muted-foreground">{s.relation_type} · shared keywords: {s.candidate.shared_keywords}</div>
                    </div>
                    <Button size="sm" className="h-6 text-xs shrink-0" onClick={() => handleAddSuggestion(s)} disabled={formLoading}><Plus className="h-3 w-3 mr-1" />Add</Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
