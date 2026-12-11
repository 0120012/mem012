import { useEffect, useState, type ReactNode } from "react"
import { LanguageContext, type Language } from "@/lib/language"

const STORAGE_KEY = "mem_language"

function detectLanguage(): Language {
  // 优先恢复手动选择，再使用浏览器首选语言。
  // 存储可能被禁用，因此同时保留浏览器默认和会话内切换。
  try {
    const saved = localStorage.getItem(STORAGE_KEY)
    if (saved === "zh-CN" || saved === "en") return saved
  } catch {
    // 浏览器限制存储时，仍可使用浏览器语言。
  }
  return /^zh(?:-|$)/i.test(navigator.language) ? "zh-CN" : "en"
}

export function LanguageProvider({ children }: { children: ReactNode }) {
  const [language, setLanguage] = useState(detectLanguage)

  useEffect(() => {
    document.documentElement.lang = language
  }, [language])

  function selectLanguage(next: Language) {
    setLanguage(next)
    try {
      localStorage.setItem(STORAGE_KEY, next)
    } catch {
      // 存储受限时保留当前会话的选择。
    }
  }

  return (
    <LanguageContext.Provider value={{ language, setLanguage: selectLanguage, t: translators[language] }}>
      {children}
    </LanguageContext.Provider>
  )
}

const translators = {
  "zh-CN": (chinese: string) => chinese,
  en: (_chinese: string, english: string) => english,
}
