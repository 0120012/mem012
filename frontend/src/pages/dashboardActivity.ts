import { api } from "@/api/client"

export const ACTIVITY_DAYS = 365
const PAGE_SIZE = 100
const localDateKey = new Intl.DateTimeFormat("sv-SE", { year: "numeric", month: "2-digit", day: "2-digit" })

export function activityDateKey(date: Date) {
  return localDateKey.format(date)
}

function memoryDateKey(value: string) {
  // PostgreSQL 的文本时间戳可能包含空格和只有小时的时区偏移。
  // 先转为 ISO 格式，再按浏览器时区归日，避免依赖浏览器的非标准解析。
  const timestamp = value.replace(" ", "T").replace(/([+-]\d{2})$/, "$1:00")
  const date = new Date(timestamp)
  return Number.isNaN(date.getTime()) ? null : activityDateKey(date)
}

export async function loadMemoryActivity(today: Date, signal: AbortSignal) {
  // 逐页统计活跃记忆和每天涉及的记忆数。
  // 两项统计共用一次分页，只保留 ID 和计数，避免将正文长期留在 Dashboard 状态里。
  const start = new Date(today)
  start.setDate(start.getDate() - (ACTIVITY_DAYS - 1))
  const firstDay = activityDateKey(start)
  const lastDay = activityDateKey(today)
  const dailyCounts = new Map<string, number>()
  const seen = new Set<string>()

  for (let offset = 0; ; offset += PAGE_SIZE) {
    signal.throwIfAborted()
    const page = await api.memories.list({ limit: PAGE_SIZE, offset }, signal)
    for (const memory of page) {
      if (seen.has(memory.memory_uuid)) continue
      seen.add(memory.memory_uuid)
      for (const day of new Set([memoryDateKey(memory.created_at), memoryDateKey(memory.updated_at)])) {
        if (day && day >= firstDay && day <= lastDay) dailyCounts.set(day, (dailyCounts.get(day) ?? 0) + 1)
      }
    }
    if (page.length < PAGE_SIZE) return { total: seen.size, dailyCounts }
  }
}
