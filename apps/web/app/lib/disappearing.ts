// Disappearing messages in every kind of DM: the timers, when a copy goes, what a message shows,
// and the timer each DM uses for the next messages, kept on this device. Hosted DMs carry the
// timer as `expires_at` (encrypted ones inside their envelope too), P2P DMs as `exp`. Times are
// in seconds.
import { TIMERS, isTimer, type Timer } from './e2ee/ephemeral'
import { int, jsonObject, jsonOr } from './schema'
import { defineSetting } from './settings'

export { TIMERS, isTimer, type Timer }

const LABELS: Record<Timer, string> = {
  300: '5 minutes',
  3_600: '1 hour',
  28_800: '8 hours',
  86_400: '1 day',
  604_800: '1 week',
  2_592_000: '30 days',
}

export const TIMER_OFF = 'Off'
export const MISMATCH_TEXT = 'Timer mismatch'

// The name of a timer; "Off" for none.
export const timerLabel = (t: number) => (isTimer(t) ? LABELS[t] : TIMER_OFF)

// The choices a timer picker offers, none first.
export const TIMER_CHOICES: readonly { value: number; label: string }[] = [
  { value: 0, label: TIMER_OFF },
  ...TIMERS.map(t => ({ value: t, label: LABELS[t] })),
]

// When this device deletes its copy: the earlier of the send time and the time it arrived here,
// plus the timer.
export const expiryOf = (sentAt: number, timer: number, receivedAt: number) =>
  Math.min(sentAt, receivedAt) + timer

// The timer a message keeps when what it carries disagrees (the signed one, the envelope's and
// the clear one): the shortest, marked as a mismatch. 0 is none.
export const agreedTimer = (values: readonly number[]): { timer: number; mismatch: boolean } => {
  const set = [...new Set(values)]
  const timed = set.filter(t => t > 0)
  return { timer: timed.length ? Math.min(...timed) : 0, mismatch: set.length > 1 }
}

// How long is left, short: "40 min", "6 h", "3 d".
export const shortLeft = (secs: number) => {
  const s = Math.max(0, secs)
  if (s < 3_600) return `${Math.max(1, Math.ceil(s / 60))} min`
  if (s < 86_400) return `${Math.ceil(s / 3_600)} h`
  return `${Math.ceil(s / 86_400)} d`
}

export const leftText = (secs: number) => `Disappears in ${shortLeft(secs)}`

// The key a DM's timer is kept under: `d:<id>` for a hosted DM, `p:<room>` for a P2P one.
export const hostedTimerKey = (dm: number) => `d:${dm}`
export const p2pTimerKey = (room: string) => `p:${room}`

export type DmTimers = Readonly<Record<string, Timer>>

export const NO_TIMERS: DmTimers = {}

// At most this many DMs keep a timer; the oldest choices go first.
const KEPT = 500

export const dmTimersKey = (username: string) => `rchat_dm_timers:${username}`

export function parseDmTimers(raw: string | null): DmTimers {
  let data: Record<string, unknown> | null
  try {
    data = jsonOr(raw, jsonObject, null)
  } catch {
    return NO_TIMERS
  }
  if (!data || data.v !== 1) return NO_TIMERS
  const dms = jsonObject.parse(data.dms)
  if (!dms.ok) return NO_TIMERS
  const out: Record<string, Timer> = {}
  for (const [k, v] of Object.entries(dms.value).slice(-KEPT)) {
    const t = int().parse(v)
    if (k.length <= 200 && t.ok && isTimer(t.value)) out[k] = t.value
  }
  return out
}

export const dmTimersValue = (t: DmTimers) => JSON.stringify({ v: 1, dms: t })

export const dmTimersSetting = defineSetting<DmTimers, [string]>({
  scope: 'account',
  key: dmTimersKey,
  decode: parseDmTimers,
  encode: dmTimersValue,
})

// The timers with `key` set to `timer`, or taken out for none.
export const withTimer = (t: DmTimers, key: string, timer: number): DmTimers => {
  const { [key]: _, ...rest } = t
  if (!isTimer(timer)) return rest
  const kept = Object.entries(rest).slice(-(KEPT - 1))
  return { ...Object.fromEntries(kept), [key]: timer }
}

export const timerFor = (t: DmTimers, key: string): number => t[key] ?? 0

// What a message says about when it goes, as the parts of it this needs.
export interface Timed {
  created_at: number
  expires_at?: number | null
  e2ee?: { timer: number } | null
}

// When this device deletes its copy of `m` and whether its timers disagree; null when it
// stays. `receivedAt` is when it first arrived here, `signed` the timer inside its envelope once
// opened.
export const messageExpiry = (
  m: Timed,
  receivedAt: number,
  signed?: number
): { at: number; mismatch: boolean } | null => {
  const clear = typeof m.expires_at === 'number' ? Math.max(0, m.expires_at - m.created_at) : 0
  const values = m.e2ee ? [clear, m.e2ee.timer, ...(signed === undefined ? [] : [signed])] : [clear]
  const { timer, mismatch } = agreedTimer(values)
  return timer ? { at: expiryOf(m.created_at, timer, receivedAt), mismatch } : null
}
