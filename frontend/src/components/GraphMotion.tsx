import { useState, type ReactNode } from "react"
import { Pause, Play } from "lucide-react"
import { Button } from "@/components/ui/button"
import { useLanguage } from "@/lib/language"
import "@/components/graph-motion.css"

export function GraphMotion({ children }: { children: ReactNode }) {
  const { t } = useLanguage()
  const [paused, setPaused] = useState(false)
  const label = paused ? t("播放星图动画", "Play graph animation") : t("暂停星图动画", "Pause graph animation")
  const Icon = paused ? Play : Pause

  return (
    <div className="graph-motion graph-starfield relative min-h-0 flex-1" data-paused={paused}>
      <div className="graph-drifting-stars" aria-hidden="true" />
      {children}
      <Button
        variant="outline"
        size="icon"
        className="absolute top-3 right-3 z-10 size-8 bg-[#111116]/90 text-neutral-200 hover:bg-neutral-800 hover:text-white motion-reduce:hidden"
        aria-label={label}
        title={label}
        onClick={() => setPaused(!paused)}
      >
        <Icon aria-hidden="true" className="size-3.5" />
      </Button>
    </div>
  )
}
