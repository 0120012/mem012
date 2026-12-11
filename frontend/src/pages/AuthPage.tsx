import { useCallback, useEffect, useState } from "react"
import { useLanguage } from "@/lib/language"
import { Check, Copy, Loader2, RefreshCw, ShieldCheck } from "lucide-react"
import { api, ApiError, type AuthRefreshResult } from "@/api/client"
import { Button } from "@/components/ui/button"

function errorMessage(error: unknown, fallback: string) {
  return error instanceof ApiError ? error.message : fallback
}

function formatRemaining(seconds: number) {
  const safeSeconds = Math.max(0, seconds)
  const minutes = Math.floor(safeSeconds / 60)
  return `${minutes}:${String(safeSeconds % 60).padStart(2, "0")}`
}

export function AuthPage() {
  const { t } = useLanguage()
  const [authToken, setAuthToken] = useState("")
  const [expiresAt, setExpiresAt] = useState<number | null>(null)
  const [now, setNow] = useState(() => Math.floor(Date.now() / 1000))
  const [refreshing, setRefreshing] = useState(false)
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState("")

  const clearToken = useCallback(() => {
    setAuthToken("")
    setExpiresAt(null)
    setCopied(false)
  }, [])

  const acceptAuthResult = useCallback((result: AuthRefreshResult) => {
    setAuthToken(result.auth_token)
    setExpiresAt(result.expires_at)
  }, [])

  const refreshToken = useCallback(
    async () => {
      setRefreshing(true)
      setError("")
      clearToken()
      try {
        const result = await api.auth.refresh()
        acceptAuthResult(result)
      } catch (caught) {
        setError(errorMessage(caught, t("授权失败", "Authorization failed")))
      } finally {
        setRefreshing(false)
      }
    },
    [acceptAuthResult, clearToken, t],
  )

  const forceRefreshToken = useCallback(() => {
    void refreshToken()
  }, [refreshToken])

  useEffect(() => {
    if (!expiresAt) return
    const timer = window.setInterval(() => {
      const currentTime = Math.floor(Date.now() / 1000)
      setNow(currentTime)
      if (currentTime >= expiresAt) {
        clearToken()
      }
    }, 1000)
    return () => window.clearInterval(timer)
  }, [clearToken, expiresAt])

  useEffect(() => {
    if (!authToken) return
    const timer = window.setInterval(async () => {
      try {
        const status = await api.auth.status()
        if (!status.valid || status.expires_at !== expiresAt) {
          clearToken()
        }
      } catch {
        clearToken()
      }
    }, 4000)
    return () => window.clearInterval(timer)
  }, [authToken, clearToken, expiresAt])

  const copyToken = async () => {
    if (!authToken) return
    try {
      await navigator.clipboard.writeText(authToken)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1500)
    } catch {
      setError(t("复制失败", "Copy failed"))
    }
  }

  const remaining = expiresAt ? expiresAt - now : 0

  return (
    <div className="workspace-page">
      <div className="workspace-page-heading">
        <h1>{t("Init 授权", "Init authorization")}</h1>
      </div>

      <div className="workspace-content-card max-w-3xl border bg-card p-4 sm:p-5">
        <span className="workspace-emblem mb-4 grid size-10 place-items-center rounded-[10px]"><ShieldCheck aria-hidden="true" className="size-5" /></span>
        <Button type="button" onClick={forceRefreshToken} disabled={refreshing} className="gap-2">
          {refreshing ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
          {t("获取 auth_token", "Get auth_token")}
        </Button>
        {error && <div className="mt-3 text-sm text-destructive">{error}</div>}
      </div>

      {authToken && expiresAt && (
        <div className="workspace-content-card mt-4 max-w-3xl border bg-card p-4 sm:p-5">
          <div className="mb-3 flex items-center justify-between gap-3">
            <div className="text-sm font-medium">auth_token</div>
            <div className="text-sm tabular-nums text-muted-foreground">
              {formatRemaining(remaining)}
            </div>
          </div>
          <pre className="max-h-40 overflow-auto rounded-md border bg-muted/50 p-3 text-xs break-all whitespace-pre-wrap">
            {authToken}
          </pre>
          <div className="mt-3 flex justify-end gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={forceRefreshToken}
              disabled={refreshing}
              className="gap-2"
            >
              <RefreshCw className="h-4 w-4" />
              {t("重新获取", "Refresh token")}
            </Button>
            <Button type="button" size="sm" onClick={copyToken} className="gap-2">
              {copied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
              {copied ? t("已复制", "Copied") : t("复制", "Copy")}
            </Button>
          </div>
        </div>
      )}
    </div>
  )
}
