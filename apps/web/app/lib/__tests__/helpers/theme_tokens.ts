import { readFileSync } from 'node:fs'

// The color tokens the app's theme defines, as `globals.css` has them now.
export function themeColorTokens() {
  const css = readFileSync(new URL('../../../globals.css', import.meta.url), 'utf8')
  const start = css.indexOf('@theme {')
  const end = css.indexOf('\n}', start)
  if (start < 0 || end < 0) throw new Error('globals.css has no theme block')
  return [...new Set(css.slice(start, end).match(/--color-[a-z0-9-]+(?=:)/g) ?? [])].sort()
}
