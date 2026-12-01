import { refusalOf } from './api_errors'
import { rate, Refused } from './refusal'
import { SLOWMODE_MAX } from './rules'
import { fmtDuration } from './voice_layout'

export const SLOWMODE_PRESETS = [
  0, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 21600,
] as const

export const CUSTOM = 'custom'

export const slowLabel = (seconds: number): string => {
  if (seconds <= 0) return 'Off'
  const h = Math.floor(seconds / 3600)
  const m = Math.floor((seconds % 3600) / 60)
  const s = seconds % 60
  const parts = [h ? `${h}h` : '', m ? `${m}m` : '', s ? `${s}s` : ''].filter(Boolean)
  return parts.join(' ')
}

export const slowTitle = (seconds: number) => `Slow mode is on: ${slowLabel(seconds)}`

export function slowInterval(seconds: number) {
  const units = [
    [Math.floor(seconds / 3600), 'hour'],
    [Math.floor((seconds % 3600) / 60), 'minute'],
    [seconds % 60, 'second'],
  ] as const
  return units
    .filter(([value]) => value > 0)
    .map(([value, unit]) => `${value} ${unit}${value === 1 ? '' : 's'}`)
    .join(' ')
}

export const isPreset = (seconds: number) =>
  (SLOWMODE_PRESETS as readonly number[]).includes(seconds)

export const customSeconds = (raw: string): number | null => {
  const text = raw.trim()
  if (!/^\d+$/.test(text)) return null
  const n = Number(text)
  return n >= 1 && n <= SLOWMODE_MAX ? n : null
}

export const slowWait = (message: string): number | null => {
  const hit = /^Slow mode: wait (\d+)s$/.exec(message)
  return hit ? Number(hit[1]) : null
}

export const clock = (ms: number): string => fmtDuration(Math.max(0, Math.ceil(ms / 1000)))

export const slowModeRefusal = (until: number, now: number) => {
  const left = until - now
  return left > 0
    ? new Refused(rate('slowmode', Math.ceil(left / 1000), 'Slow mode: ' + clock(left)))
    : null
}

export function slowRefusalWait(e: unknown) {
  const why = refusalOf(e)
  if (why.kind !== 'rate') return null
  const wait =
    why.control === 'slowmode'
      ? why.retryAfter
      : why.status === 429 && why.control === null
        ? slowWait(why.message)
        : null
  return wait !== null && wait > 0 && wait <= SLOWMODE_MAX ? wait : null
}
