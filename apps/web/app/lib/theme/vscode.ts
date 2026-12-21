import { TODAY_SEED, tokens, type Mode } from './scheme'
import { anything, parseJson } from '../schema'

export type ThemeSyntax = Record<string, string>

export interface ImportedTheme {
  id: string
  label: string
  appearance: Exclude<Mode, 'black'>
  colors: Record<string, string>
  syntax?: ThemeSyntax
}

type Rgba = { r: number; g: number; b: number; a: number }

const HEX = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i

const clamp = (value: number, min = 0, max = 1) => Math.min(max, Math.max(min, value))

const decode = (value: number) =>
  value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4

const encode = (value: number) => {
  const v = clamp(value)
  return v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055
}

const channel = (value: number) =>
  Math.round(clamp(value, 0, 255))
    .toString(16)
    .padStart(2, '0')

const hex = (color: { r: number; g: number; b: number }) =>
  `#${channel(color.r)}${channel(color.g)}${channel(color.b)}`

const parseNumber = (value: string, percent = false) => {
  const n = Number.parseFloat(value)
  return Number.isFinite(n) ? (percent ? n / 100 : n) : null
}

const parseHex = (value: string): Rgba | null => {
  const raw = value.replace(/^#/, '')
  if (!HEX.test(`#${raw}`)) return null
  const expand = (part: string) => Number.parseInt(part.length === 1 ? part + part : part, 16)
  if (raw.length <= 4) {
    return {
      r: expand(raw[0]!),
      g: expand(raw[1]!),
      b: expand(raw[2]!),
      a: raw.length === 4 ? expand(raw[3]!) / 255 : 1,
    }
  }
  return {
    r: Number.parseInt(raw.slice(0, 2), 16),
    g: Number.parseInt(raw.slice(2, 4), 16),
    b: Number.parseInt(raw.slice(4, 6), 16),
    a: raw.length === 8 ? Number.parseInt(raw.slice(6, 8), 16) / 255 : 1,
  }
}

const parseColorFunction = (value: string): Rgba | null => {
  const match = /^color\(\s*(display-p3|srgb)\s+([^)]*)\)$/i.exec(value)
  if (!match) return null
  const [channelsText, alphaText] = match[2]!.split('/')
  const values = channelsText!
    .trim()
    .split(/\s+/)
    .map(part => parseNumber(part, part.endsWith('%')))
  if (values.length !== 3 || values.some(value => value === null)) return null
  const alpha =
    alphaText === undefined ? 1 : parseNumber(alphaText.trim(), alphaText.trim().endsWith('%'))
  if (alpha === null) return null
  const [r, g, b] = values as [number, number, number]
  if (match[1]!.toLowerCase() === 'srgb')
    return { r: r * 255, g: g * 255, b: b * 255, a: clamp(alpha) }
  const linear = [r, g, b].map(decode) as [number, number, number]
  const srgb = [
    1.2249401762805 * linear[0] - 0.2249401762805 * linear[1],
    -0.042056961239 * linear[0] + 1.042056961239 * linear[1],
    -0.0196375547643 * linear[0] - 0.0786360655012 * linear[1] + 1.0982736202656 * linear[2],
  ]
  return {
    r: encode(srgb[0]!) * 255,
    g: encode(srgb[1]!) * 255,
    b: encode(srgb[2]!) * 255,
    a: clamp(alpha),
  }
}

const parseRgbFunction = (value: string): Rgba | null => {
  const match = /^rgba?\(\s*([^)]*)\)$/i.exec(value)
  if (!match) return null
  const body = match[1]!.trim()
  let parts: string[]
  if (body.includes(',')) {
    parts = body.split(',').map(part => part.trim())
  } else {
    const [rgbText, alphaText] = body.split('/')
    parts = rgbText!.trim().split(/\s+/)
    if (alphaText !== undefined) parts.push(alphaText.trim())
  }
  if (parts.length < 3 || parts.length > 4) return null
  const rgb = parts.slice(0, 3).map(part => parseNumber(part, part.endsWith('%')))
  if (rgb.some(value => value === null)) return null
  const alpha = parts[3] === undefined ? 1 : parseNumber(parts[3]!, parts[3]!.endsWith('%'))
  if (alpha === null) return null
  return {
    r: (rgb[0]! as number) * (parts[0]!.endsWith('%') ? 255 : 1),
    g: (rgb[1]! as number) * (parts[1]!.endsWith('%') ? 255 : 1),
    b: (rgb[2]! as number) * (parts[2]!.endsWith('%') ? 255 : 1),
    a: clamp(alpha),
  }
}

export const parseThemeColor = (value: unknown): Rgba | null => {
  if (typeof value !== 'string') return null
  const text = value.trim()
  return text.startsWith('#')
    ? parseHex(text)
    : (parseColorFunction(text) ?? parseRgbFunction(text))
}

const flatten = (color: Rgba, base: Rgba): string =>
  hex({
    r: color.r * color.a + base.r * (1 - color.a),
    g: color.g * color.a + base.g * (1 - color.a),
    b: color.b * color.a + base.b * (1 - color.a),
  })

const rgb = (value: string): Rgba => parseThemeColor(value) ?? { r: 0, g: 0, b: 0, a: 1 }

const luminance = (value: string) => {
  const color = rgb(value)
  return (
    0.2126 * decode(color.r / 255) + 0.7152 * decode(color.g / 255) + 0.0722 * decode(color.b / 255)
  )
}

const contrast = (first: string, second: string) => {
  const a = luminance(first)
  const b = luminance(second)
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
}

const mix = (first: string, second: string, amount: number) => {
  const a = rgb(first)
  const b = rgb(second)
  return hex({
    r: a.r + (b.r - a.r) * amount,
    g: a.g + (b.g - a.g) * amount,
    b: a.b + (b.b - a.b) * amount,
  })
}

const readableOn = (surface: string, preferred: string, minimum = 4.5) => {
  const white = '#ffffff'
  const black = '#000000'
  if (contrast(preferred, surface) >= minimum) return preferred
  return contrast(white, surface) >= contrast(black, surface) ? white : black
}

const parseJsonc = (source: string): unknown => {
  let output = ''
  let quote = false
  let escaped = false
  for (let i = 0; i < source.length; i++) {
    const char = source[i]
    const next = source[i + 1]
    if (quote) {
      output += char
      if (escaped) escaped = false
      else if (char === '\\') escaped = true
      else if (char === '"') quote = false
      continue
    }
    if (char === '"') {
      quote = true
      output += char
      continue
    }
    if (char === '/' && next === '/') {
      while (i < source.length && source[i] !== '\n') i++
      output += '\n'
      continue
    }
    if (char === '/' && next === '*') {
      i += 2
      while (i < source.length && !(source[i] === '*' && source[i + 1] === '/')) i++
      i++
      output += ' '
      continue
    }
    output += char
  }
  const parsed = parseJson(output.replace(/,\s*([}\]])/g, '$1'), anything)
  if (!parsed.ok) throw new Error('That VS Code theme is not valid JSON.')
  return parsed.value
}

const record = (value: unknown): Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {}

const slug = (value: string) => {
  const clean = value
    .normalize('NFC')
    .split('')
    .filter(char => {
      const code = char.charCodeAt(0)
      return code >= 0x20 && code !== 0x7f && (code < 0x202a || code > 0x202e)
    })
    .join('')
    .trim()
  const id = clean
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 42)
  return id || `theme-${Math.random().toString(16).slice(2, 10)}`
}

const pick = (colors: Record<string, unknown>, ...keys: string[]) => {
  for (const key of keys) {
    const parsed = parseThemeColor(colors[key])
    if (parsed) return parsed
  }
  return null
}

const syntaxScopes: Record<string, string[]> = {
  keyword: ['keyword.control', 'keyword', 'storage'],
  string: ['string'],
  number: ['constant.numeric'],
  comment: ['comment'],
  function: ['entity.name.function', 'support.function'],
  type: ['entity.name.type', 'entity.name.class', 'support.type'],
  variable: ['variable.other.readwrite', 'variable'],
  property: ['variable.other.property', 'support.type.property-name'],
  tag: ['entity.name.tag'],
  attribute: ['entity.other.attribute-name'],
}

const parseSyntax = (value: unknown, canvas: Rgba, foreground: string): ThemeSyntax | undefined => {
  if (!Array.isArray(value)) return undefined
  const rules = value.flatMap(rule => {
    const item = record(rule)
    const settings = record(item.settings)
    const scope = typeof item.scope === 'string' ? item.scope.split(',') : []
    return [{ settings, scope: scope.map(value => value.trim()).filter(Boolean) }]
  })
  const result: ThemeSyntax = {}
  for (const [type, scopes] of Object.entries(syntaxScopes)) {
    for (const scope of scopes) {
      let selected: unknown
      let depth = -1
      for (const rule of rules) {
        for (const candidate of rule.scope) {
          if (scope !== candidate && !scope.startsWith(`${candidate}.`)) continue
          const nextDepth = candidate.split('.').length
          if (nextDepth >= depth && rule.settings.foreground !== undefined) {
            depth = nextDepth
            selected = rule.settings.foreground
          }
        }
      }
      const color = parseThemeColor(selected)
      if (color) {
        result[type] = flatten(color, canvas)
        break
      }
    }
  }
  if (foreground) result.foreground = foreground
  return Object.keys(result).length > 0 ? result : undefined
}

export const parseVsCodeTheme = (source: string, filename = 'VS Code theme'): ImportedTheme => {
  if (source.length > 1_000_000) throw new Error('That theme file is too large (1 MB maximum).')
  const value = record(parseJsonc(source))
  const colors = record(value.colors)
  const canvasColor = pick(colors, 'editor.background', 'editorPane.background')
  if (!canvasColor) throw new Error('That VS Code theme has no editor.background color.')
  const canvas = { r: canvasColor.r, g: canvasColor.g, b: canvasColor.b, a: 1 }
  const appearance =
    value.type === 'light' || value.type === 'hc-light' || luminance(hex(canvas)) >= 0.179
      ? 'light'
      : 'dark'
  const base = tokens(TODAY_SEED, appearance)
  const canvasHex = hex(canvas)
  const raised = pick(colors, 'editorWidget.background', 'dropdown.background')
  const surface = raised
    ? flatten(raised, canvas)
    : mix(canvasHex, base.surface, appearance === 'dark' ? 0.55 : 0.25)
  const sidebarColor = pick(colors, 'sideBar.background', 'activityBar.background')
  const sidebar = sidebarColor ? flatten(sidebarColor, canvas) : surface
  const terminalColor = pick(colors, 'terminal.background', 'panel.background')
  const terminal = terminalColor ? flatten(terminalColor, canvas) : canvasHex
  const foregroundColor = pick(colors, 'editor.foreground', 'foreground')
  const foreground = foregroundColor ? flatten(foregroundColor, canvas) : base['on-surface']
  const accentColor = pick(
    colors,
    'focusBorder',
    'button.background',
    'textLink.foreground',
    'activityBarBadge.background',
    'progressBar.background',
    'badge.background'
  )
  const accent = accentColor ? flatten(accentColor, canvas) : base.primary
  const primaryContainer = mix(canvasHex, accent, appearance === 'dark' ? 0.35 : 0.12)
  const surfaceVariant = mix(surface, foreground, appearance === 'dark' ? 0.18 : 0.1)
  const outlineColor = pick(colors, 'panel.border', 'editorGroup.border', 'contrastBorder')
  const outline = outlineColor
    ? flatten(outlineColor, canvas)
    : mix(surface, foreground, appearance === 'dark' ? 0.5 : 0.35)
  const error = pick(colors, 'editorError.foreground', 'errorForeground')
  const warning = pick(colors, 'editorWarning.foreground', 'warningForeground')
  const textMutedColor = pick(colors, 'descriptionForeground', 'disabledForeground')
  const textMuted = textMutedColor
    ? flatten(textMutedColor, rgb(surface))
    : readableOn(surface, base['on-surface-variant'])
  const codeBlue = pick(colors, 'editorInfo.foreground', 'textLink.foreground')
  const codeOrange = pick(colors, 'editorWarning.foreground', 'editor.findMatchForeground')
  const syntax = parseSyntax(value.tokenColors, canvas, foreground)
  const vars: Record<string, string> = {
    '--color-primary': accent,
    '--color-on-primary': readableOn(accent, '#ffffff'),
    '--color-primary-container': primaryContainer,
    '--color-on-primary-container': readableOn(primaryContainer, foreground),
    '--color-secondary': mix(surface, accent, 0.45),
    '--color-on-secondary': readableOn(mix(surface, accent, 0.45), foreground),
    '--color-secondary-container': mix(surface, accent, 0.22),
    '--color-on-secondary-container': readableOn(mix(surface, accent, 0.22), foreground),
    '--color-tertiary': mix(surface, accent, 0.65),
    '--color-on-tertiary': readableOn(mix(surface, accent, 0.65), foreground),
    '--color-tertiary-container': mix(surface, accent, 0.3),
    '--color-on-tertiary-container': readableOn(mix(surface, accent, 0.3), foreground),
    '--color-surface': surface,
    '--color-on-surface': readableOn(surface, foreground, 7),
    '--color-surface-variant': surfaceVariant,
    '--color-on-surface-variant': readableOn(surfaceVariant, textMuted),
    '--color-surface-container-lowest': canvasHex,
    '--color-surface-container-low': mix(canvasHex, surface, 0.35),
    '--color-surface-container': mix(canvasHex, surface, 0.58),
    '--color-surface-container-high': mix(canvasHex, surface, 0.78),
    '--color-surface-container-highest': raised
      ? flatten(raised, canvas)
      : mix(canvasHex, surface, 0.9),
    '--color-surface-dim': canvasHex,
    '--color-surface-bright': mix(surface, foreground, appearance === 'dark' ? 0.2 : 0.05),
    '--color-outline': outline,
    '--color-outline-variant': mix(surface, outline, 0.6),
    '--color-inverse-surface': readableOn(surface, foreground, 7),
    '--color-inverse-on-surface': readableOn(readableOn(surface, foreground, 7), foreground),
    '--color-inverse-primary': accent,
    '--color-error': error ? flatten(error, canvas) : base.error,
    '--color-on-error': readableOn(error ? flatten(error, canvas) : base.error, '#ffffff'),
    '--color-error-container': mix(canvasHex, error ? flatten(error, canvas) : base.error, 0.3),
    '--color-on-error-container': readableOn(
      mix(canvasHex, error ? flatten(error, canvas) : base.error, 0.3),
      foreground
    ),
    '--color-status-red': error ? flatten(error, canvas) : base.error,
    '--color-status-yellow': warning
      ? flatten(warning, canvas)
      : (base['status-yellow'] ?? '#ffd54f'),
    '--color-status-green': base['status-green'] ?? '#7dd97b',
    '--color-mention-bar': accent,
    '--color-code-blue': codeBlue ? flatten(codeBlue, rgb(terminal)) : accent,
    '--color-code-orange': codeOrange
      ? flatten(codeOrange, rgb(terminal))
      : mix(accent, foreground, 0.35),
    '--color-mute-fg': error ? flatten(error, canvas) : base.error,
    '--color-mention': `${accent}22`,
    '--color-mention-hover': `${accent}33`,
    '--color-spoiler': mix(surface, foreground, 0.35),
  }
  if (syntax) {
    const syntaxVars: Record<string, string> = {
      keyword: '--color-primary',
      string: '--color-status-green',
      number: '--color-status-yellow',
      comment: '--color-outline',
      function: '--color-tertiary',
      type: '--color-code-blue',
      variable: '--color-on-surface',
      property: '--color-code-orange',
      tag: '--color-tertiary',
      attribute: '--color-code-orange',
    }
    for (const [name, variable] of Object.entries(syntaxVars)) {
      const color = syntax[name]
      if (color) vars[variable] = color
    }
  }
  // Sidebar and terminal are kept as custom properties so the CSS layer can target those areas
  // without changing component markup. These are intentionally valid CSS colors only.
  Object.assign(vars, {
    '--rchat-theme-sidebar': sidebar,
    '--rchat-theme-sidebar-foreground': readableOn(sidebar, foreground),
    '--rchat-theme-terminal': terminal,
    '--rchat-theme-terminal-foreground': readableOn(terminal, foreground),
    '--rchat-theme-editor-foreground': foreground,
  })
  const title =
    typeof value.name === 'string'
      ? value.name
      : typeof value.label === 'string'
        ? value.label
        : filename.replace(/\.[^.]+$/, '')
  return {
    id: slug(title),
    label: title.trim().slice(0, 48) || 'VS Code theme',
    appearance,
    colors: vars,
    syntax,
  }
}

export const cssForTheme = (theme: ImportedTheme): string => {
  const safe = theme.id.replace(/[^a-z0-9_-]/gi, '')
  const declarations = Object.entries(theme.colors)
    .filter(
      ([key, value]) => /^--[a-z0-9-]+$/i.test(key) && /^#[0-9a-f]{6}(?:[0-9a-f]{2})?$/i.test(value)
    )
    .map(([key, value]) => `${key}:${value};`)
    .join('')
  const syntax = theme.syntax ?? {}
  const syntaxRules = Object.entries(syntax)
    .filter(([key, value]) => /^[a-z][a-z0-9-]*$/.test(key) && /^#[0-9a-f]{6}$/i.test(value))
    .map(([key, value]) => `--rchat-syntax-${key}:${value};`)
    .join('')
  return `:root[data-rchat-custom-theme="${safe}"],:root[data-rchat-custom-theme="${safe}"] .stage{${declarations}${syntaxRules}}`
}
