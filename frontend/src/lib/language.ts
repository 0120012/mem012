import { createContext, useContext } from "react"

export type Language = "en" | "zh-CN"
export type Translate = (chinese: string, english: string) => string

export const LanguageContext = createContext<{
  language: Language
  setLanguage: (language: Language) => void
  t: Translate
}>({ language: "en", setLanguage: () => {}, t: (_, english) => english })

export function useLanguage() {
  return useContext(LanguageContext)
}
