// "Also hide what this server's rules flag", per account and P2P identity on this device:
// `{v: 1, on, offered}`, `offered` the P2P servers the choice was offered in. Off by default.
// Hiding only changes what this reader sees; nothing stored or sent changes.
import { arr, bool, jsonOr, lit, obj, str } from '../schema'

export interface RuleHide {
  on: boolean
  offered: string[]
}

export const NO_RULE_HIDE: RuleHide = { on: false, offered: [] }

// The P2P servers an offer is remembered for; the oldest go first.
export const OFFERED_MAX = 500

export const ruleHideKey = (username: string) => `rchat_p2p_rule_hide:${username}`

const stored = obj({ v: lit(1), on: bool, offered: arr(str()) })

export const parseRuleHide = (raw: string | null): RuleHide => {
  const v = raw ? jsonOr(raw, stored, null) : null
  return v ? { on: v.on, offered: v.offered.slice(-OFFERED_MAX) } : NO_RULE_HIDE
}

export const ruleHideText = (r: RuleHide) =>
  JSON.stringify({ v: 1, on: r.on, offered: r.offered.slice(-OFFERED_MAX) })

export const offered = (r: RuleHide, room: string) => r.offered.includes(room)

// The choice after the offer in `room` was answered: `on` turns hiding on, null leaves it.
export const answered = (r: RuleHide, room: string, on: boolean | null): RuleHide => ({
  on: on ?? r.on,
  offered: offered(r, room) ? r.offered : [...r.offered, room].slice(-OFFERED_MAX),
})
