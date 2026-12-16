// How this device shares a screen: a quality choice and whether the share's audio comes along.
// One setting for every account and P2P identity on the device, read by every call. What a share
// sends at most comes from the caps the account's instance publishes.

import { SETTING_DEFAULTS as D } from './admin/rows.gen'
import { bool, choice, int, nullable, obj, opt, str } from './schema'
import { defineSetting, versioned } from './settings'

export const SHARE_PRESETS = ['text', 'smooth', 'custom'] as const
export type SharePreset = (typeof SHARE_PRESETS)[number]

// Picture heights a share can be kept under; the tallest stands for the source's own size.
export const SHARE_HEIGHTS = [240, 480, 720, 1080, 1440, 2160] as const
export type ShareHeight = (typeof SHARE_HEIGHTS)[number]
export const SOURCE_HEIGHT: ShareHeight = 2160

export const SHARE_RATES = [15, 30, 60, 90, 120] as const
export type ShareRate = (typeof SHARE_RATES)[number]

// What a share captures: a screen or a window, picked in the system's own picker, or a capture
// device (a camera or a capture card) picked here.
export const SHARE_SOURCES = ['screen', 'window', 'device'] as const
export type ShareSourceKind = (typeof SHARE_SOURCES)[number]

export const SOURCE_CHOICES: readonly { value: ShareSourceKind; label: string }[] = [
  { value: 'screen', label: 'Screen' },
  { value: 'window', label: 'Window' },
  { value: 'device', label: 'Capture device' },
]

// What a capture starts from; `id` names the capture device, null for the system's default.
export type ShareFrom =
  { kind: 'screen' | 'window'; audioApp?: string | null } | { kind: 'device'; id: string | null }

export interface ShareOptions {
  source: ShareSourceKind
  // The capture device last chosen.
  device: string | null
  preset: SharePreset
  // The custom choice; the named presets bring their own.
  height: ShareHeight
  fps: ShareRate
  audio: boolean
  // People in the call who are not watching get a still picture of the share now and then.
  preview: boolean
}

export const DEFAULT_SHARE_OPTIONS: ShareOptions = {
  source: 'screen',
  device: null,
  preset: 'text',
  height: 1080,
  fps: 30,
  audio: true,
  preview: true,
}

const PRESET: Record<Exclude<SharePreset, 'custom'>, { height: ShareHeight; fps: ShareRate }> = {
  text: { height: 1080, fps: 30 },
  smooth: { height: 1440, fps: 60 },
}

export const PRESET_CHOICES: readonly { value: SharePreset; label: string }[] = [
  { value: 'text', label: 'Sharp text' },
  { value: 'smooth', label: 'Smooth' },
  { value: 'custom', label: 'Custom' },
]

// What a share sends at most on an instance.
export interface ShareCaps {
  height: number
  fps: number
  kbps: number
}

export const DEFAULT_SHARE_CAPS: Readonly<ShareCaps> = Object.freeze({
  height: D.SCREEN_SHARE_MAX_HEIGHT,
  fps: D.SCREEN_SHARE_MAX_FPS,
  kbps: D.SCREEN_SHARE_MAX_KBPS,
})

export type ShareHint = 'text' | 'motion' | 'detail'
export type ShareDegradation = 'maintain-resolution' | 'maintain-framerate'

// What one share captures and sends: the picture it is kept under, and the encoder's budget.
export interface ShareTarget {
  width: number
  height: ShareHeight
  fps: ShareRate
  bitrate: number
  hint: ShareHint
  degradation: ShareDegradation
}

const WIDTH: Record<ShareHeight, number> = {
  240: 426,
  480: 854,
  720: 1280,
  1080: 1920,
  1440: 2560,
  2160: 3840,
}

const KBPS: Record<ShareHeight, Record<ShareRate, number>> = {
  240: { 15: 300, 30: 500, 60: 700, 90: 700, 120: 700 },
  480: { 15: 1200, 30: 2000, 60: 3000, 90: 3000, 120: 3000 },
  720: { 15: 2000, 30: 3000, 60: 4500, 90: 4500, 120: 4500 },
  1080: { 15: 3000, 30: 4500, 60: 6000, 90: 6000, 120: 6000 },
  1440: { 15: 4000, 30: 5500, 60: 6000, 90: 6000, 120: 6000 },
  2160: { 15: 4500, 30: 6000, 60: 6000, 90: 6000, 120: 6000 },
}

const BITS_PER_PIXEL_PER_FRAME = 0.02
// Under this budget a moving picture keeps its size, not its frame rate.
const SMOOTH_MIN_BPS = 500_000

const under = <T extends number>(steps: readonly T[], wanted: T, cap: number): T =>
  steps.reduce((best, step) => (step <= wanted && step <= cap ? step : best), steps[0])

// The heights and frame rates an instance's caps leave to choose from.
export const offeredHeights = (caps: ShareCaps): ShareHeight[] => {
  const top = under(SHARE_HEIGHTS, SOURCE_HEIGHT, caps.height)
  return SHARE_HEIGHTS.filter(h => h <= top)
}
export const offeredRates = (caps: ShareCaps): ShareRate[] => {
  const top = under(SHARE_RATES, 120, caps.fps)
  return SHARE_RATES.filter(r => r <= top)
}

const hintOf = (preset: SharePreset): ShareHint =>
  preset === 'text' ? 'text' : preset === 'smooth' ? 'motion' : 'detail'

export function shareTarget(options: ShareOptions, caps: ShareCaps): ShareTarget {
  const wanted = options.preset === 'custom' ? options : PRESET[options.preset]
  const height = under(SHARE_HEIGHTS, wanted.height, caps.height)
  const fps = under(SHARE_RATES, wanted.fps, caps.fps)
  const width = WIDTH[height]
  const bitrate = Math.min(
    caps.kbps * 1000,
    Math.round(Math.max(KBPS[height][fps] * 1000, BITS_PER_PIXEL_PER_FRAME * width * height * fps))
  )
  const hint = hintOf(options.preset)
  const degradation: ShareDegradation =
    hint === 'motion' && height !== SOURCE_HEIGHT && bitrate >= SMOOTH_MIN_BPS
      ? 'maintain-framerate'
      : 'maintain-resolution'
  return { width, height, fps, bitrate, hint, degradation }
}

export const heightLabel = (height: ShareHeight) =>
  height === SOURCE_HEIGHT ? 'Source' : `${height}p`

// "1080p at 30 FPS", as the setup dialog and the share menu say it.
export const targetLabel = (target: ShareTarget) =>
  target.height === SOURCE_HEIGHT
    ? `Your screen's resolution at ${target.fps} FPS`
    : `${target.height}p at ${target.fps} FPS`

// What a share with `target` sends, and what it keeps when the connection is slow.
export const targetLine = (target: ShareTarget) =>
  target.hint === 'detail'
    ? targetLabel(target)
    : `${targetLabel(target)}. Keeps ${
        target.degradation === 'maintain-framerate' ? 'motion smooth' : 'the picture sharp'
      } on a slow connection.`

// What a share started with `options` captures.
export const shareFrom = (options: ShareOptions): ShareFrom =>
  options.source === 'device' ? { kind: 'device', id: options.device } : { kind: options.source }

const stored = obj({
  source: opt(choice(...SHARE_SOURCES)),
  device: opt(nullable(str({ max: 512 }))),
  preset: choice(...SHARE_PRESETS),
  height: int({ min: 1, max: 100_000 }),
  fps: int({ min: 1, max: 1000 }),
  audio: bool,
  preview: opt(bool),
}).map((r): ShareOptions => ({
  source: r.source ?? DEFAULT_SHARE_OPTIONS.source,
  device: r.device ?? null,
  preset: r.preset,
  height: under(SHARE_HEIGHTS, SOURCE_HEIGHT, r.height),
  fps: under(SHARE_RATES, 120, r.fps),
  audio: r.audio,
  preview: r.preview ?? DEFAULT_SHARE_OPTIONS.preview,
}))

export const SHARE_OPTIONS = defineSetting<ShareOptions>({
  scope: 'device',
  key: () => 'rchat_screen_share',
  ...versioned(
    1,
    stored,
    v => ({
      source: v.source,
      device: v.device,
      preset: v.preset,
      height: v.height,
      fps: v.fps,
      audio: v.audio,
      preview: v.preview,
    }),
    DEFAULT_SHARE_OPTIONS
  ),
})
