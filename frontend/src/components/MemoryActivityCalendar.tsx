import { useState, type KeyboardEvent } from "react"
import { cn } from "@/lib/utils"
import { useLanguage } from "@/lib/language"
import { ACTIVITY_DAYS, activityDateKey } from "@/pages/dashboardActivity"

const levels = ["bg-muted", "bg-foreground/25", "bg-foreground/45", "bg-foreground/65", "bg-foreground/90"]
const keySteps: Record<string, number> = { ArrowUp: -1, ArrowDown: 1, ArrowLeft: -7, ArrowRight: 7 }

export function MemoryActivityCalendar({ today, counts }: { today: Date; counts: ReadonlyMap<string, number> }) {
  const { language, t } = useLanguage()
  const levelLabels = language === "zh-CN" ? ["0 条", "1 条", "2 至 3 条", "4 至 7 条", "8 条及以上"] : ["0 memories", "1 memory", "2–3 memories", "4–7 memories", "8+ memories"]
  const dateLabel = new Intl.DateTimeFormat(language, { dateStyle: "full" })
  const monthLabel = new Intl.DateTimeFormat(language, { month: "short" })
  // 按周排列过去 365 天，显示每天创建或最近更新的记忆数量。
  // 使用本地日历日期递增，避免夏令时切换改变当周的格子位置。
  const firstDay = new Date(today)
  firstDay.setDate(firstDay.getDate() - (ACTIVITY_DAYS - 1))
  const padding = firstDay.getDay()
  const weeks = Math.ceil((ACTIVITY_DAYS + padding) / 7)
  const days = Array.from({ length: ACTIVITY_DAYS }, (_, index) => {
    const date = new Date(firstDay)
    date.setDate(date.getDate() + index)
    const count = counts.get(activityDateKey(date)) ?? 0
    const level = count === 0 ? 0 : count === 1 ? 1 : count <= 3 ? 2 : count <= 7 ? 3 : 4
    return { date, level, label: t(`${dateLabel.format(date)}，${count} 条记忆活动`, `${dateLabel.format(date)}, ${count} ${count === 1 ? "memory with activity" : "memories with activity"}`) }
  })
  const [selected, setSelected] = useState(days.length - 1)

  function moveFocus(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const step = keySteps[event.key]
    if (step === undefined) return
    event.preventDefault()
    event.currentTarget.parentElement?.querySelector<HTMLButtonElement>(`[data-day-index="${index + step}"]`)?.focus()
  }

  return (
    <>
      <div className="flex gap-2" role="group" aria-label={t("每日记忆活动热力图，可用方向键查看相邻日期", "Daily memory activity heatmap. Use arrow keys to browse dates.")}>
        <div className="mt-6 grid shrink-0 grid-rows-[repeat(7,11px)] gap-[3px] text-[10px] leading-[11px] text-muted-foreground" aria-hidden="true">
          <span className="row-start-2">{t("一", "Mon")}</span>
          <span className="row-start-4">{t("三", "Wed")}</span>
          <span className="row-start-6">{t("五", "Fri")}</span>
        </div>
        <div className="min-w-0 flex-1 overflow-x-auto px-1 pb-2 [scrollbar-color:var(--muted-foreground)_transparent] [scrollbar-width:thin]">
          <div className="min-w-[740px] w-full">
            <div className="grid h-6 gap-[3px] text-xs text-muted-foreground" aria-hidden="true" style={{ gridTemplateColumns: `repeat(${weeks}, minmax(0, 1fr))` }}>
              {days.map(({ date }, index) => date.getDate() === 1 && (
                <span key={index} className="whitespace-nowrap" style={{ gridColumn: Math.min(Math.floor((index + padding) / 7) + 1, weeks - 2) }}>
                  {monthLabel.format(date)}
                </span>
              ))}
            </div>
            <div className="grid grid-rows-[repeat(7,minmax(0,1fr))] gap-[3px]" style={{ gridTemplateColumns: `repeat(${weeks}, minmax(0, 1fr))`, aspectRatio: `${weeks} / 7` }}>
              {days.map(({ level, label }, index) => (
                <button
                  key={index}
                  type="button"
                  data-day-index={index}
                  aria-label={label}
                  aria-pressed={selected === index}
                  title={label}
                  tabIndex={selected === index ? 0 : -1}
                  onClick={() => setSelected(index)}
                  onFocus={() => setSelected(index)}
                  onKeyDown={(event) => moveFocus(event, index)}
                  className={cn("rounded-[2px] border border-foreground/10 focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-ring hover:border-foreground", levels[level], selected === index && "ring-1 ring-foreground/50")}
                  style={{ gridRow: (index + padding) % 7 + 1, gridColumn: Math.floor((index + padding) / 7) + 1 }}
                />
              ))}
            </div>
          </div>
        </div>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 text-xs text-muted-foreground">
        <p>{days[selected].label}</p>
        <div className="flex items-center gap-[3px]" aria-label={t("颜色说明", "Activity scale")}>
          <span className="mr-1">{t("少", "Less")}</span>
          {levels.map((color, index) => <span key={color} role="img" aria-label={levelLabels[index]} title={levelLabels[index]} className={cn("size-[11px] rounded-[2px] border border-foreground/10", color)} />)}
          <span className="ml-1">{t("多", "More")}</span>
        </div>
      </div>
    </>
  )
}
