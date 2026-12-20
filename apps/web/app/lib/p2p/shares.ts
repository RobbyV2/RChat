import { core, answer } from './core_load'
import { LOCAL, type Local } from './limits'

// Per-sender content shares of P2P servers: what one sender's content may take of a
// room's and of every server's content budget, counted over a rolling day of local receipt in
// hourly buckets (limits.ts `share`).

export type ShareLimits = Local['share']

type Hours = Pick<ShareLimits, 'hourMs' | 'hours'>

// [hour, events, bytes] per hour with receipts, oldest first.
export type Share = [number, number, number][]

export const shareKey = (room: string | null, ik: string) => `share\n${room ?? ''}\n${ik}`
// The sender's purges of a room over the same day, kept with the room's shares.
export const purgeShareKey = (room: string, ik: string) => `${shareKey(room, ik)}\npurge`

// Stored rows are untrusted. Malformed and expired buckets count nothing.
export const shareLive = (s: unknown, now: number, lim: Hours = LOCAL.share): Share =>
  answer(core().shareLive(JSON.stringify(s ?? null), now, lim.hourMs, lim.hours))

export const shareTotal = (s: Share) =>
  answer<{ n: number; b: number }>(core().shareTotal(JSON.stringify(s)))

export const shareAdd = (s: Share, now: number, bytes: number, lim: Hours = LOCAL.share): Share =>
  answer(core().shareAdd(JSON.stringify(s), now, bytes, lim.hourMs))

export const withinShare = (s: Share, bytes: number, frac: number, cap: number, capBytes: number) =>
  core().withinShare(JSON.stringify(s), bytes, frac, cap, capBytes)
