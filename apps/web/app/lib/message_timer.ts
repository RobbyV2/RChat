import { sharedRules } from './perms'

// Seconds on the wire. Only a deliberate zero clears a setting. Older peers can omit it
// when renaming a role or channel without silently changing its retention.
// Labels use these literal types at startup. Both builds verify this list against the core.
export const TIMERS = [300, 3_600, 28_800, 86_400, 604_800, 2_592_000] as const
export type Timer = (typeof TIMERS)[number]
export type TimerSetting = 0 | Timer
export const isTimer = (n: unknown): n is Timer =>
  typeof n === 'number' && sharedRules().content_timer(n)

export const validTimerSetting = (n: unknown): n is TimerSetting => n === 0 || isTimer(n)

// Use one unit throughout (seconds on hosted messages, ms on peer records).
export const expiryOf = (sentAt: number, timer: number, receivedAt: number) =>
  sharedRules().content_expiry(sentAt, timer, receivedAt)

// The caller supplies the sender's actual memberships, never roles mentioned in the body.
export function postTimer<Id>(
  channel: unknown,
  held: Iterable<Id>,
  role: (id: Id) => unknown
): TimerSetting {
  const number = (value: unknown) => (typeof value === 'number' ? value : 0)
  return sharedRules().content_post_timer(
    number(channel),
    Float64Array.from(held, id => number(role(id)))
  ) as TimerSetting
}
