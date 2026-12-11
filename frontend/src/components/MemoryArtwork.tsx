import { useEffect, useRef } from "react"

export function MemoryArtwork() {
  const canvasRef = useRef<HTMLCanvasElement>(null)

  useEffect(() => {
    // 绘制由点组成的立体环，作为 Dashboard 的装饰图案。
    // 使用固定的投影和采样，使画面可复现，同时省去网络资源和动画循环。
    const canvas = canvasRef.current
    const context = canvas?.getContext("2d")
    if (!canvas || !context) return
    context.clearRect(0, 0, canvas.width, canvas.height)

    const turn = Math.PI * 2
    const tilt = 0.87
    const roll = -0.36
    for (let ring = 0; ring < 27; ring++) {
      const crossSection = (ring / 27) * turn
      for (let point = 0; point < 142; point++) {
        const angle = ((point + (ring % 2) / 2) / 142) * turn
        const width = 59 + 11 * Math.cos(angle * 3 + 0.7)
        const distance = 157 + width * Math.cos(crossSection)
        const x = distance * Math.cos(angle)
        const y = distance * Math.sin(angle)
        const z = width * Math.sin(crossSection)
        const projectedY = y * Math.cos(tilt) - z * Math.sin(tilt)
        const depth = Math.max(0, (y * Math.sin(tilt) + z * Math.cos(tilt) + 220) / 460)
        const px = canvas.width / 2 + x * Math.cos(roll) - projectedY * Math.sin(roll)
        const py = canvas.height / 2 + x * Math.sin(roll) + projectedY * Math.cos(roll)
        context.fillStyle = `rgba(225, 225, 225, ${0.045 + depth ** 2 * 0.53})`
        context.beginPath()
        context.arc(px, py, 0.55 + depth * 0.95, 0, turn)
        context.fill()
      }
    }
  }, [])

  return <canvas ref={canvasRef} width={520} height={370} className="workspace-artwork" aria-hidden="true" />
}
