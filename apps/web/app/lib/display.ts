// How this device draws the app: zoom, message text and spacing, compact messages, links, color
// saturation and GIFs while motion is reduced. One record for every account and P2P identity on the device, kept through
// `writeLocal` as `{ v: 1, ...fields }`. Every field is read on its own and clamped to its range,
// so a value from another client or an older range never breaks the rest.

import { defineSetting, versioned } from './settings'
import { anything, bool, obj, orElse } from './schema'
import { TODAY_SEED, schemeFor, tokens, type OutlineChoice } from './theme/scheme'
import type { Theme } from './types'

export interface Range {
  min: number
  max: number
  step: number
  initial: number
}

export const ZOOM: Range = { min: 0.5, max: 2, step: 0.1, initial: 1 }
export const TEXT: Range = { min: 12, max: 24, step: 1, initial: 14 }
export const SATURATION: Range = { min: 0, max: 1, step: 0.05, initial: 1 }

// The space between message groups, as steps of the spacing scale: half of it sits above a
// group and half below.
export const GAPS = ['none', '3xs', '2xs', 'xs', 'sm', 'md', 'lg'] as const
export type Gap = (typeof GAPS)[number]
export const GAP_PX: Record<Gap, number> = {
  none: 0,
  '3xs': 4,
  '2xs': 8,
  xs: 12,
  sm: 16,
  md: 24,
  lg: 32,
}
export const GAP: Range = { min: 0, max: GAPS.length - 1, step: 1, initial: GAPS.indexOf('xs') }

// What GIFs do while motion is reduced: play, play while pointed at, or show their first frame.
export const GIF_MODES = ['play', 'hover', 'still'] as const
export type GifMode = (typeof GIF_MODES)[number]
export const CHANNEL_TYPING = [
  { value: 'dots', label: 'Dots' },
  { value: 'avatars', label: 'Avatars' },
  { value: 'off', label: 'Off' },
] as const
export type ChannelTyping = (typeof CHANNEL_TYPING)[number]['value']
export const GIF_MODE_CHOICES: readonly { value: GifMode; label: string }[] = [
  { value: 'play', label: 'Play' },
  { value: 'hover', label: 'When pointed at' },
  { value: 'still', label: 'Never' },
]

export const PICKER_CHOICES = [
  { value: 'auto', label: 'Auto' },
  { value: 'emoji', label: 'Emoji' },
  { value: 'gifs', label: 'GIFs' },
  { value: 'hidden', label: 'Hidden' },
] as const
type PickerChoice = (typeof PICKER_CHOICES)[number]['value']
export type PickerTab = Extract<PickerChoice, 'emoji' | 'gifs'>

// A draft in progress usually needs an inline emoji. The choice is made once per opening.
export const pickerTab = (
  choice: PickerChoice,
  gifs: boolean,
  writing: boolean
): PickerTab | null => {
  if (choice === 'hidden') return null
  if (!gifs || choice === 'emoji' || (choice === 'auto' && writing)) return 'emoji'
  return 'gifs'
}

export interface Display {
  zoom: number
  // Message text in px at 100% zoom.
  text: number
  gap: Gap
  compact: boolean
  compactAvatars: boolean
  underline: boolean
  picker: PickerChoice
  sendButton: boolean
  showOwnCamera: boolean
  mirrorOwnCamera: boolean
  // A screen share that starts in a call is watched at once, without Watch stream.
  watchStreams: boolean
  mutedUnread: boolean
  // Screen readers read new messages while the list is at its newest.
  announce: boolean
  // The message toolbar: its quick reactions, or only its More button.
  toolbarReactions: boolean
  toolbarMoreOnly: boolean
  // A double-click on a message answers it, or edits your own.
  doubleClick: boolean
  channelTyping: ChannelTyping
  saturation: number
  gifs: GifMode
  // The seed used to derive the app's accent palette. Kept on this device so it applies to
  // every account and hosted instance in this browser.
  accent: string
  // Black mode's accessible outline choice. Other modes keep their built-in outline.
  outline: OutlineChoice
}

export const DISPLAY_DEFAULT: Display = {
  zoom: ZOOM.initial,
  text: TEXT.initial,
  gap: 'xs',
  compact: false,
  compactAvatars: false,
  underline: true,
  picker: 'auto',
  sendButton: true,
  showOwnCamera: true,
  mirrorOwnCamera: true,
  watchStreams: false,
  mutedUnread: true,
  announce: false,
  toolbarReactions: true,
  toolbarMoreOnly: false,
  doubleClick: true,
  channelTyping: 'dots',
  saturation: SATURATION.initial,
  gifs: 'hover',
  accent: TODAY_SEED,
  outline: { kind: 'preset', id: 'neutral' },
}

const decimals = (step: number) => (String(step).split('.')[1] ?? '').length

// `n` on `range`: inside its bounds and on its steps. Anything not a number is the initial value.
export const clampTo = (range: Range, n: unknown): number => {
  if (typeof n !== 'number' || !Number.isFinite(n)) return range.initial
  const inside = Math.min(range.max, Math.max(range.min, n))
  const snapped = range.min + Math.round((inside - range.min) / range.step) * range.step
  return Number(Math.min(range.max, snapped).toFixed(decimals(range.step)))
}

const flag = (name: BoolKey) => orElse(bool, DISPLAY_DEFAULT[name])

type BoolKey = {
  [K in keyof Display]: Display[K] extends boolean ? K : never
}[keyof Display]

const gifsOf = (x: unknown): GifMode =>
  (GIF_MODES as readonly unknown[]).includes(x) ? (x as GifMode) : DISPLAY_DEFAULT.gifs

const gapOf = (x: unknown): Gap =>
  (GAPS as readonly unknown[]).includes(x) ? (x as Gap) : DISPLAY_DEFAULT.gap

const typingOf = (x: unknown): ChannelTyping =>
  CHANNEL_TYPING.find(choice => choice.value === x)?.value ?? DISPLAY_DEFAULT.channelTyping

const COLOR = /^#[0-9a-f]{6}$/i
const outlineOf = (x: unknown): OutlineChoice => {
  if (!x || typeof x !== 'object') return DISPLAY_DEFAULT.outline
  const value = x as { kind?: unknown; id?: unknown; color?: unknown }
  if (value.kind === 'custom' && typeof value.color === 'string' && COLOR.test(value.color))
    return { kind: 'custom', color: value.color.toLowerCase() }
  if (
    value.kind === 'preset' &&
    typeof value.id === 'string' &&
    ['neutral', 'accent', 'white', 'yellow', 'cyan'].includes(value.id)
  )
    return { kind: 'preset', id: value.id as 'neutral' | 'accent' | 'white' | 'yellow' | 'cyan' }
  return DISPLAY_DEFAULT.outline
}

// The old default and two-button layouts become automatic. Keep a hidden button or
// an explicit GIF shortcut on devices where the emoji button was switched off.
const pickerOf = (picker: unknown, emojiButton: unknown, gifButton: unknown): PickerChoice =>
  PICKER_CHOICES.find(choice => choice.value === picker)?.value ??
  (emojiButton === false ? (gifButton === true ? 'gifs' : 'hidden') : 'auto')

// Each field is read on its own: one of another shape is its default.
const displayCodec = versioned<Display>(
  1,
  obj({
    zoom: anything.map(n => clampTo(ZOOM, n)),
    text: anything.map(n => clampTo(TEXT, n)),
    gap: anything.map(gapOf),
    compact: flag('compact'),
    compactAvatars: flag('compactAvatars'),
    underline: flag('underline'),
    picker: anything,
    gifButton: anything,
    emojiButton: anything,
    sendButton: flag('sendButton'),
    showOwnCamera: flag('showOwnCamera'),
    mirrorOwnCamera: flag('mirrorOwnCamera'),
    watchStreams: flag('watchStreams'),
    mutedUnread: flag('mutedUnread'),
    announce: flag('announce'),
    toolbarReactions: flag('toolbarReactions'),
    toolbarMoreOnly: flag('toolbarMoreOnly'),
    doubleClick: flag('doubleClick'),
    channelTyping: anything.map(typingOf),
    saturation: anything.map(n => clampTo(SATURATION, n)),
    gifs: anything.map(gifsOf),
    accent: anything.map(value =>
      typeof value === 'string' && COLOR.test(value) ? value.toLowerCase() : DISPLAY_DEFAULT.accent
    ),
    outline: anything.map(outlineOf),
  }).map(({ picker, gifButton, emojiButton, ...rest }) => ({
    ...rest,
    picker: pickerOf(picker, emojiButton, gifButton),
  })),
  d => ({ ...d }),
  DISPLAY_DEFAULT
)

export const parseDisplay = displayCodec.decode

export const displayValue = displayCodec.encode

export const DISPLAY_KEY = 'rchat_display'

export const displaySetting = defineSetting<Display>({
  scope: 'device',
  key: () => DISPLAY_KEY,
  decode: parseDisplay,
  encode: displayValue,
})

export type ZoomStep = 'in' | 'out' | 'reset'

export const zoomed = (zoom: number, step: ZoomStep) =>
  step === 'reset' ? ZOOM.initial : clampTo(ZOOM, zoom + (step === 'in' ? ZOOM.step : -ZOOM.step))

export const percent = (n: number) => `${Math.round(n * 100)}%`

// What the message rows draw from the display record: compact rows put the time and name on
// the text's line, with a small picture only when asked for.
export interface MessageLook {
  compact: boolean
  avatar: number | null
}

export const messageLook = (
  d: Pick<Display, 'compact' | 'compactAvatars'>,
  inThread = false
): MessageLook =>
  d.compact
    ? { compact: true, avatar: d.compactAvatars ? 20 : null }
    : { compact: false, avatar: inThread ? 30 : 36 }

// The custom properties the page takes from the record (colors come from `saturated`).
export const displayVars = (d: Display): Record<string, string> => ({
  '--app-zoom': String(d.zoom),
  '--app-message-text': `${d.text / 16}rem`,
  '--app-message-group-gap': d.gap === 'none' ? '0px' : `var(--space-${d.gap})`,
})

// Derived colors are emitted only when a user chose a non-default accent, lowered saturation, or
// a Black outline. This leaves the stylesheet's carefully tuned default palette untouched,
// including vintage mode and imported VS Code styles.
export const themeVars = (theme: Theme, d: Pick<Display, 'accent' | 'outline' | 'saturation'>) => {
  const customAccent = d.accent.toLowerCase() !== TODAY_SEED
  const customOutline = d.outline.kind === 'custom' || d.outline.id !== 'neutral'
  const customSaturation = d.saturation < SATURATION.max
  if (!customAccent && !customSaturation && !(theme === 'black' && customOutline)) return {}
  return Object.fromEntries(
    Object.entries(schemeFor(d.accent, theme, d.outline, { saturation: d.saturation })).map(
      ([name, value]) => [`--color-${name}`, value]
    )
  )
}

// Whether a GIF plays automatically or only during interaction, subject to the account's
// autoplay choice and the device's reduced-motion setting.
export const gifPlays = (
  animated: boolean,
  motion: 'off' | 'reduced' | 'full',
  mode: GifMode,
  pointed: boolean,
  autoplay = true
) => {
  if (!animated) return true
  if (motion !== 'full' && mode === 'still') return false
  return pointed || (autoplay && (motion === 'full' || mode === 'play'))
}

// A file that may move, by its name.
export const animatedName = (name: string) => /\.gif$/i.test(name)

// The theme's colors at `saturation`, made by the theme generator with every palette's chroma
// scaled (the error colors keep theirs); nothing at full saturation, where the stylesheet's
// colors stand.
export const saturated = (theme: Theme, saturation: number): Record<string, string> => {
  if (saturation >= SATURATION.max) return {}
  const out: Record<string, string> = {}
  for (const [name, color] of Object.entries(tokens(TODAY_SEED, theme, undefined, { saturation })))
    out[`--color-${name}`] = color
  return out
}

const ZOOM_KEYS: Record<string, ZoomStep> = {
  '=': 'in',
  '+': 'in',
  '-': 'out',
  _: 'out',
  '0': 'reset',
  Equal: 'in',
  NumpadAdd: 'in',
  Minus: 'out',
  NumpadSubtract: 'out',
  Digit0: 'reset',
  Numpad0: 'reset',
}

// Mod with =, + or - zooms, and with 0 resets (by the key, or where the layout puts other
// characters there, by the physical key); null for any other key. Mod is Cmd on Apple devices
// and Ctrl elsewhere.
export const zoomKey = (
  e: Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'metaKey' | 'altKey'>,
  apple: boolean
): ZoomStep | null => {
  const mod = apple ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey
  if (!mod || e.altKey) return null
  return ZOOM_KEYS[e.key] ?? ZOOM_KEYS[e.code] ?? null
}

// The early script's part: the zoom before the app starts, so the first paint is at its size.
export const EARLY_ZOOM = `try{var z=JSON.parse(localStorage.getItem('${DISPLAY_KEY}')||'{}').zoom;if(typeof z==='number'&&z>=${ZOOM.min}&&z<=${ZOOM.max})document.documentElement.style.setProperty('--app-zoom',String(z))}catch(e){}`
