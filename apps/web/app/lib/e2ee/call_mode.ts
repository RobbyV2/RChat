// DM call modes: what a caller offers and how a callee treats an offer.
import type { DmLocal } from './dm_mode'
import type { Parsed } from './call_frames'

export type DmCallChoice = 'encrypted' | 'plain'

// A DM's calls follow its message lock unless the caller picks the other mode.
export const defaultChoice = (local: DmLocal | undefined): DmCallChoice =>
  local && !local.encrypt ? 'plain' : 'encrypted'

export type OfferRing = 'ring_encrypted' | 'ring_plain' | 'ask_unverified' | 'legacy'

// `f` is the offer when it was valid; `raw` says a frame came at all. A callee that holds the
// DM's group or ever used encryption there asks before answering a call it can't verify.
export const onOffer = (
  f: Parsed | null,
  raw: boolean,
  v: { hasGroup: boolean; ever: boolean }
): OfferRing => {
  if (f && f.kind === 'offer') return f.mode === 'e2ee' ? 'ring_encrypted' : 'ring_plain'
  return raw && (v.hasGroup || v.ever) ? 'ask_unverified' : 'legacy'
}

export const ASK_UNVERIFIED = "This call can't be verified as encrypted. Answer without encryption?"
