// Where an imported settings file's fun effects and app style go: the effects tab of the page,
// which owns both. Nothing is applied while no tab is bound.
import { importFxShared, parseFxPrefs, fxShared, fxValue, type FxPrefs } from './prefs'
import { styleOptions, type Style } from './style'

export type FunShared = Omit<FxPrefs, 'birthday'>
export interface StyleShared {
  style: Style
  options: ReturnType<typeof styleOptions>
}

export interface FxConfigTarget {
  importFun(value: FunShared): boolean
  importStyle(value: StyleShared): void
}

let target: FxConfigTarget | null = null

export const fxConfig = {
  bind(next: FxConfigTarget) {
    target = next
    return () => {
      if (target === next) target = null
    }
  },
  current: () => target,
}

// A file's fun effects section, read field by field; the birthday never travels.
export const cleanFun = (value: unknown): FunShared | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const local = parseFxPrefs(null)
  return fxShared(parseFxPrefs(fxValue(importFxShared(local, value))))
}

export const cleanStyle = (value: unknown): StyleShared | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const { style, options } = value as Record<string, unknown>
  if (style !== 'standard' && style !== 'vintage') return null
  return { style, options: styleOptions(options) }
}
