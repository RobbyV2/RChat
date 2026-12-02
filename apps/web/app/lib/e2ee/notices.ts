// Signed notices: what a manager's device signs when a server's encryption turns on or off, or
// its settings change.

import { sha256 } from '@noble/hashes/sha2.js'
import { arr, bool, choice, int, jsonOr, lit, obj, str } from '../schema'
import { cat, hex, lp } from './bytes'

export type NoticeKind = 'on' | 'off' | 'settings'
// How much messages are padded.
export type Pad = 'standard' | 'large' | 'off'

export interface SpaceSettings {
  public: boolean
  compliance: boolean
  historyShare: boolean
  linkPreviews: boolean
  webhooksPlain: boolean
  requireE2eeCalls: boolean
  disappearSecs: number
  rotateSecs: number
  pad: Pad
  // The accounts whose later notices are accepted without a warning.
  managers: string[]
}

export interface Notice {
  kind: NoticeKind
  space: string
  generation: number
  settings: SpaceSettings
  actor: string
  device: string
  // When it was signed, in milliseconds.
  ts: number
  // The hash of the space's previous notice, empty for its first.
  prev: string
}

// Most managers a notice names.
export const MANAGERS_MAX = 50

const decoder = new TextDecoder('utf-8', { fatal: true })

const U32 = { min: 0, max: 0xffffffff }

const noticeSchema = obj({
  v: lit(1),
  kind: choice('on', 'off', 'settings'),
  space: str(),
  generation: int(U32),
  settings: obj({
    public: bool,
    compliance: bool,
    history_share: bool,
    link_previews: bool,
    webhooks_plain: bool,
    require_e2ee_calls: bool,
    disappear_secs: int(U32),
    rotate_secs: int(U32),
    pad: choice('standard', 'large', 'off'),
    managers: arr(str(), { max: MANAGERS_MAX }),
  }),
  actor: str(),
  device: str(),
  ts: int({ min: 0 }),
  prev: str(),
})

// Reads a notice body; null when it is not one. Fields it does not know are ignored.
export const parseNotice = (body: Uint8Array): Notice | null => {
  let text: string
  try {
    text = decoder.decode(body)
  } catch {
    return null
  }
  const o = jsonOr(text, noticeSchema, null)
  if (!o) return null
  const s = o.settings
  return {
    kind: o.kind,
    space: o.space,
    generation: o.generation,
    settings: {
      public: s.public,
      compliance: s.compliance,
      historyShare: s.history_share,
      linkPreviews: s.link_previews,
      webhooksPlain: s.webhooks_plain,
      requireE2eeCalls: s.require_e2ee_calls,
      disappearSecs: s.disappear_secs,
      rotateSecs: s.rotate_secs,
      pad: s.pad,
      managers: s.managers,
    },
    actor: o.actor,
    device: o.device,
    ts: o.ts,
    prev: o.prev,
  }
}

// The hash a later notice names this one by: over the stored bytes.
export const noticeHash = (body: Uint8Array) => hex(sha256(body))

// What the actor's device signs.
export const noticeSigInput = (body: Uint8Array) => cat(lp('rchat notice v1'), body)

// Whether `body` is a notice that follows the one hashed as `prevHash` (empty: the first).
export const chainOk = (prevHash: string, body: Uint8Array) => parseNotice(body)?.prev === prevHash
