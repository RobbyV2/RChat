// How this device draws the app: zoom, message text and spacing, compact messages, links, color
// saturation and GIFs while motion is reduced. One record for every account and P2P identity on the device, kept through
// `writeLocal` as `{ v: 1, ...fields }`. Every field is read on its own and clamped to its range,
// so a value from another client or an older range never breaks the rest.

import { defineSetting } from './settings'
import { jsonObject, jsonOr } from './schema'
import { TODAY_SEED, tokens } from './theme/scheme'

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
}

const decimals = (step: number) => (String(step).split('.')[1] ?? '').length

// `n` on `range`: inside its bounds and on its steps. Anything not a number is the initial value.
export const clampTo = (range: Range, n: unknown): number => {
  if (typeof n !== 'number' || !Number.isFinite(n)) return range.initial
  const inside = Math.min(range.max, Math.max(range.min, n))
  const snapped = range.min + Math.round((inside - range.min) / range.step) * range.step
  return Number(Math.min(range.max, snapped).toFixed(decimals(range.step)))
}

const flag = (x: unknown, fallback: boolean) => (typeof x === 'boolean' ? x : fallback)

const gifsOf = (x: unknown): GifMode =>
  (GIF_MODES as readonly unknown[]).includes(x) ? (x as GifMode) : DISPLAY_DEFAULT.gifs

const gapOf = (x: unknown): Gap =>
  (GAPS as readonly unknown[]).includes(x) ? (x as Gap) : DISPLAY_DEFAULT.gap

export const parseDisplay = (raw: string | null): Display => {
  const data = jsonOr(raw, jsonObject, null)
  if (data === null || data.v !== 1) return DISPLAY_DEFAULT
  return {
    zoom: clampTo(ZOOM, data.zoom),
    text: clampTo(TEXT, data.text),
    gap: gapOf(data.gap),
    compact: flag(data.compact, DISPLAY_DEFAULT.compact),
    compactAvatars: flag(data.compactAvatars, DISPLAY_DEFAULT.compactAvatars),
    underline: flag(data.underline, DISPLAY_DEFAULT.underline),
    // The old default and two-button layouts become automatic. Keep a hidden button or
    // an explicit GIF shortcut on devices where the emoji button was switched off.
    picker:
      PICKER_CHOICES.find(choice => choice.value === data.picker)?.value ??
      (data.emojiButton === false ? (data.gifButton === true ? 'gifs' : 'hidden') : 'auto'),
    sendButton: flag(data.sendButton, DISPLAY_DEFAULT.sendButton),
    showOwnCamera: flag(data.showOwnCamera, DISPLAY_DEFAULT.showOwnCamera),
    mirrorOwnCamera: flag(data.mirrorOwnCamera, DISPLAY_DEFAULT.mirrorOwnCamera),
    watchStreams: flag(data.watchStreams, DISPLAY_DEFAULT.watchStreams),
    mutedUnread: flag(data.mutedUnread, DISPLAY_DEFAULT.mutedUnread),
    announce: flag(data.announce, DISPLAY_DEFAULT.announce),
    toolbarReactions: flag(data.toolbarReactions, DISPLAY_DEFAULT.toolbarReactions),
    toolbarMoreOnly: flag(data.toolbarMoreOnly, DISPLAY_DEFAULT.toolbarMoreOnly),
    doubleClick: flag(data.doubleClick, DISPLAY_DEFAULT.doubleClick),
    channelTyping:
      CHANNEL_TYPING.find(choice => choice.value === data.channelTyping)?.value ??
      DISPLAY_DEFAULT.channelTyping,
    saturation: clampTo(SATURATION, data.saturation),
    gifs: gifsOf(data.gifs),
  }
}

export const displayValue = (d: Display) => JSON.stringify({ v: 1, ...d })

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
export const saturated = (theme: 'light' | 'dark', saturation: number): Record<string, string> => {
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
