import { useState } from "react"
import { ArrowRight } from "lucide-react"
import { useNavigate, Navigate } from "react-router-dom"
import { useAuth } from "@/auth/AuthContext"
import { useLanguage } from "@/lib/language"
import { LanguageMenu } from "@/components/LanguageMenu"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Card, CardHeader, CardTitle, CardDescription, CardContent } from "@/components/ui/card"

export function LoginPage() {
  const { t } = useLanguage()
  const { login, isLoggedIn, isLoading } = useAuth()
  const navigate = useNavigate()
  const [key, setKey] = useState("")
  const [error, setError] = useState("")
  const [loading, setLoading] = useState(false)

  if (!isLoading && isLoggedIn) {
    return <Navigate to="/dashboard" replace />;
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    setError("")
    setLoading(true)
    const result = await login(key)
    setLoading(false)
    if (result.success) {
      navigate("/dashboard")
    } else {
      setError(result.error || t("认证失败", "Authentication failed"))
    }
  }

  return (
    <main className="dark relative isolate flex min-h-svh items-center justify-center overflow-hidden bg-background px-5 py-12 text-foreground [color-scheme:dark]">
      <LanguageMenu className="absolute top-4 right-4 z-10 size-8 shadow-none" />
      <style>{`
        /* What：叠加灰雾位移与按钮扫光，形成黑白动态层次。 */
        /* Why：仅动画化位移和透明度，减少重绘，并通过 motion-safe 尊重减少动态设置。 */
        @keyframes login-fog {
          0%, 100% { transform: translate3d(-10%, -6%, 0) scale(1); opacity: .55; }
          50% { transform: translate3d(10%, 8%, 0) scale(1.15); opacity: 1; }
        }
        @keyframes login-shine {
          0%, 65% { transform: translateX(-160%) skewX(-20deg); }
          100% { transform: translateX(420%) skewX(-20deg); }
        }
      `}</style>
      <div aria-hidden="true" className="pointer-events-none absolute -inset-[30%] -z-10 bg-[radial-gradient(ellipse_at_20%_35%,rgba(255,255,255,0.22),transparent_32%),radial-gradient(ellipse_at_75%_65%,rgba(255,255,255,0.16),transparent_30%),radial-gradient(ellipse_at_55%_15%,rgba(255,255,255,0.1),transparent_30%)] blur-3xl motion-safe:animate-[login-fog_18s_ease-in-out_infinite]" />
      <div aria-hidden="true" className="pointer-events-none absolute -inset-[30%] -z-10 bg-[radial-gradient(ellipse_at_65%_30%,rgba(255,255,255,0.14),transparent_25%),radial-gradient(ellipse_at_30%_75%,rgba(255,255,255,0.18),transparent_30%)] blur-3xl motion-safe:animate-[login-fog_27s_ease-in-out_infinite_reverse]" />
      <Card className="w-full max-w-[420px] bg-card/95 shadow-2xl">
        <CardHeader className="space-y-3 p-7 pb-7 sm:p-9 sm:pb-8">
          <CardTitle><h1 className="text-2xl font-semibold tracking-tight">{t("登录 Mem", "Sign in to Mem")}</h1></CardTitle>
          <CardDescription className="leading-relaxed text-zinc-400">{t("输入访问密钥，继续管理你的记忆。", "Enter your access key to manage your memories.")}</CardDescription>
        </CardHeader>
        <CardContent className="px-7 pb-7 sm:px-9 sm:pb-9">
          <form onSubmit={handleSubmit} className="flex flex-col gap-6">
            <div className="flex flex-col gap-3">
              <Label htmlFor="key" className="text-sm text-zinc-300">{t("访问密钥", "Access key")}</Label>
              <Input
                id="key"
                type="password"
                value={key}
                onChange={(e) => setKey(e.target.value)}
                placeholder={t("请输入密钥", "Enter your access key")}
                disabled={loading}
                className="h-12 bg-background px-4"
                aria-invalid={!!error}
                aria-describedby={error ? "login-error" : undefined}
                autoFocus
              />
            </div>
            {error && <p id="login-error" role="alert" className="text-sm text-foreground">{error}</p>}
            <Button type="submit" disabled={loading} className="group relative h-12 overflow-hidden rounded-lg border border-white/40 bg-gradient-to-b from-white to-zinc-300 font-semibold text-black shadow-[0_1px_0_rgba(255,255,255,0.4)_inset,0_4px_16px_rgba(255,255,255,0.06)] hover:shadow-[0_0_24px_rgba(255,255,255,0.16)] motion-safe:transition-[transform,box-shadow] motion-safe:duration-300 motion-safe:hover:-translate-y-0.5 motion-safe:active:translate-y-0 disabled:shadow-none">
              <span aria-hidden="true" className="pointer-events-none absolute inset-y-0 left-0 w-1/3 bg-gradient-to-r from-transparent via-white/80 to-transparent opacity-0 motion-safe:animate-[login-shine_5s_ease-in-out_infinite] motion-safe:opacity-100 group-disabled:hidden" />
              <span className="relative">{loading ? t("验证中...", "Verifying…") : t("登录", "Sign in")}</span>
              <ArrowRight aria-hidden="true" className="relative motion-safe:transition-transform motion-safe:duration-300 motion-safe:group-hover:translate-x-1 group-disabled:hidden" />
            </Button>
          </form>
        </CardContent>
      </Card>
    </main>
  )
}
