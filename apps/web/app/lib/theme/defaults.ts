import type { Theme } from '../types'

export const THEME_KEY = 'rchat_theme'
export const DEFAULT_THEME: Theme = 'black'
export const THEME_COLORS: Record<Theme, string> = {
  light: '#fef7ff',
  dark: '#141218',
  black: '#000000',
}
export const DEFAULT_THEME_COLOR = THEME_COLORS[DEFAULT_THEME]

export const themeOrDefault = (value: unknown): Theme =>
  value === 'light' || value === 'dark' || value === 'black' ? value : DEFAULT_THEME

// The HTML already has the default. Apply a saved choice before React starts, even on
// pages that never load an account. No storage write is needed to choose the default.
export const EARLY_THEME = `try{var t=localStorage.getItem('${THEME_KEY}'),p=${JSON.stringify(THEME_COLORS)};if(!Object.prototype.hasOwnProperty.call(p,t))t='${DEFAULT_THEME}';document.documentElement.dataset.theme=t;var m=document.querySelector('meta[name="theme-color"]');if(m)m.setAttribute('content',p[t])}catch(e){}`
