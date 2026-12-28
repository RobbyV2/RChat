import { arr, choice, obj, record, str } from '../schema'
import { defineSetting, fieldCodec } from '../settings'
import { time } from '../platform/time'
import type { Theme } from '../types'
import { cssForTheme, type ImportedTheme } from './vscode'

export const THEME_LIBRARY_KEY = 'rchat_theme_library_v1'
export const ACTIVE_THEME_KEY = 'rchat_theme_active'
export const ACTIVE_THEME_CSS_KEY = 'rchat_theme_active_css'
export const ACTIVE_THEME_ID_KEY = 'rchat_theme_active_id'

const importedTheme = {
  id: str({ min: 1, max: 80 }),
  label: str({ min: 1, max: 80 }),
  appearance: choice('light', 'dark'),
  colors: record(str({ max: 9 }), { max: 100 }),
  syntax: record(str({ max: 9 }), { max: 32 }).optional(),
}
const themeLibrary = defineSetting<ImportedTheme[]>({
  scope: 'device',
  key: () => THEME_LIBRARY_KEY,
  ...fieldCodec('themes', arr(obj(importedTheme), { max: 50 }), []),
})
const rawString = {
  decode: (value: string | null) => value,
  encode: (value: string | null) => value,
}
const activeTheme = defineSetting<string | null>({
  scope: 'device',
  key: () => ACTIVE_THEME_KEY,
  ...rawString,
})
const activeCss = defineSetting<string | null>({
  scope: 'device',
  key: () => ACTIVE_THEME_CSS_KEY,
  ...rawString,
})
const activeId = defineSetting<string | null>({
  scope: 'device',
  key: () => ACTIVE_THEME_ID_KEY,
  ...rawString,
})

const listeners = new Set<() => void>()

export const getThemes = (): ImportedTheme[] => themeLibrary.read()

const notify = () => listeners.forEach(listener => listener())

export const subscribeThemes = (listener: () => void) => {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

const storageChanged = (key: string) => {
  if (typeof window === 'undefined') return
  if (typeof StorageEvent === 'function') window.dispatchEvent(new StorageEvent('storage', { key }))
  else window.dispatchEvent(new Event('storage'))
}

const writeThemes = (themes: ImportedTheme[]) => {
  themeLibrary.write(themes.slice(0, 50))
  storageChanged(THEME_LIBRARY_KEY)
  notify()
}

export const installTheme = (theme: ImportedTheme): ImportedTheme => {
  const themes = getThemes()
  const id = themes.some(existing => existing.id === theme.id)
    ? `${theme.id}-${time().now().toString(36)}`
    : theme.id
  const installed = { ...theme, id }
  writeThemes([...themes.filter(existing => existing.id !== id), installed])
  return installed
}

export const removeTheme = (id: string, mode: Theme): void => {
  const wasActive = getActiveThemeId() === id
  writeThemes(getThemes().filter(theme => theme.id !== id))
  if (wasActive) setActiveTheme(null, mode)
}

export const getActiveThemeId = (): string | null => {
  const value = activeTheme.read()
  return value && getThemes().some(theme => theme.id === value) ? value : null
}

const cssStyle = () => {
  if (typeof document === 'undefined') return null
  if (
    typeof document.getElementById !== 'function' ||
    typeof document.createElement !== 'function' ||
    !document.head ||
    typeof document.head.appendChild !== 'function'
  )
    return null
  let style = document.getElementById('rchat-custom-theme') as HTMLStyleElement | null
  if (!style) {
    style = document.createElement('style')
    style.id = 'rchat-custom-theme'
    document.head.appendChild(style)
  }
  return style
}

export const applyActiveTheme = (mode: Theme): void => {
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  if (!document.documentElement || typeof document.documentElement.removeAttribute !== 'function')
    return
  const id = getActiveThemeId()
  const theme = id ? getThemes().find(item => item.id === id) : undefined
  const style = cssStyle()
  if (!theme || theme.appearance !== (mode === 'light' ? 'light' : 'dark')) {
    document.documentElement.removeAttribute('data-rchat-custom-theme')
    if (style) style.textContent = ''
    if (activeCss.read() !== null) activeCss.clear()
    if (activeId.read() !== null) activeId.clear()
    notify()
    return
  }
  const css = cssForTheme(theme)
  document.documentElement.dataset.rchatCustomTheme = theme.id
  if (style) style.textContent = css
  if (activeCss.read() !== css) activeCss.write(css)
  if (activeId.read() !== theme.id) activeId.write(theme.id)
  notify()
}

export const setActiveTheme = (id: string | null, mode: Theme): void => {
  if (id === null) activeTheme.clear()
  else activeTheme.write(id)
  applyActiveTheme(mode)
}

/** Applies the last active theme before React mounts, for a flash-free first paint. */
export const applyStoredThemeStyle = (): void => {
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  const css = activeCss.read()
  const id = activeId.read()
  if (!css || !id || getActiveThemeId() !== id) return
  const style = cssStyle()
  if (style) style.textContent = css
  document.documentElement.dataset.rchatCustomTheme = id
}
