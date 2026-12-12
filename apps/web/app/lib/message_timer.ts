// Seconds on the wire. Only a deliberate zero clears a setting. Older peers can omit it
// when renaming a role or channel without silently changing its retention.
export const TIMERS = [300, 3_600, 28_800, 86_400, 604_800, 2_592_000] as const
export type Timer = (typeof TIMERS)[number]
export type TimerSetting = 0 | Timer
export const isTimer = (n: unknown): n is Timer =>
  typeof n === 'number' && (TIMERS as readonly number[]).includes(n)

export const validTimerSetting = (n: unknown): n is TimerSetting => n === 0 || isTimer(n)

// Use one unit throughout (seconds on hosted messages, ms on peer records).
export const expiryOf = (sentAt: number, timer: number, receivedAt: number) =>
  Math.min(sentAt, receivedAt) + timer

// The caller supplies the sender's actual memberships, never roles mentioned in the body.
export function postTimer<Id>(
  channel: unknown,
  held: Iterable<Id>,
  role: (id: Id) => unknown
): TimerSetting {
  let least: TimerSetting = isTimer(channel) ? channel : 0
  for (const id of held) {
    const seconds = role(id)
    if (isTimer(seconds) && (!least || seconds < least)) least = seconds
  }
  return least
}
