import { readLocal, writeLocal } from '../instances'
import type { Theme } from '../types'
import { THEME_COLORS, THEME_KEY, themeOrDefault } from './defaults'

// Where the app keeps this device's theme and streamer mode. The docs site reads and writes the
// same keys.
export { THEME_KEY }
export const STREAMER_KEY = 'rchat_streamer'
// Where the app keeps what this device draws for people (avatar_setting.ts).
export const AVATARS_KEY = 'rchat_avatars'
// Where the app keeps when animated pictures play on this device (avatar_motion.ts).
export const AVATAR_MOTION_KEY = 'rchat_avatar_motion'

// A missing preference leaves the current tab's appearance alone.
export const parseTheme = (raw: string | null): Theme | null =>
  raw === null ? null : themeOrDefault(raw)

export const keptTheme = () => parseTheme(readLocal(THEME_KEY))

// Shows `theme` on this page.
export function showTheme(theme: Theme) {
  if (typeof document === 'undefined') return
  document.documentElement.dataset.theme = theme
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', THEME_COLORS[theme])
}

// Keeps `theme` as this device's theme and shows it.
export function keepTheme(theme: Theme) {
  writeLocal(THEME_KEY, theme)
  showTheme(theme)
}
