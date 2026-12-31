export interface TabData {
  id: number
  title: string
  isActive: boolean
  position: number
  closable: boolean
  url: string
  icon?: string
}

export type ShortcutKeySetting = Record<string, string>
export type ShortcutKey = string

export interface TabCreateOptions {
  active?: boolean
  position?: number
  allowNonLocal?: boolean
}
