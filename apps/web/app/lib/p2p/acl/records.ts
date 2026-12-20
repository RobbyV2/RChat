// Storage and checkpoint operations needed by the page. The evaluator and
// its differential test implementation do not have to load to use them.
import { b64u, utf8 } from '../canonical'
import { hybridSign, identityTexts, sign, type KeyPair } from '../keys'
import type { Checkpoint, CheckpointBody } from './checkpoint'
import { CHECKPOINT_TAG } from './constants.gen'
import { quantumRules } from './rules'

export const evalKey = (room: string) => `eval:${room}`

// A dropped event's header: its core with what indexing and evidence read of its content
// (targets, roles, bits, codes, devices, watermarks), without bulk such as certificates and
// profiles. A header counts as every kind of evidence; it never takes effect.
export function headerContent(c: Record<string, unknown> | null): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  const small = (v: unknown) =>
    typeof v === 'number' || typeof v === 'boolean' || (typeof v === 'string' && v.length <= 128)
  for (const [k, v] of Object.entries(c ?? {})) {
    if (small(v)) out[k] = v
    else if (Array.isArray(v) && v.length <= 16 && v.every(x => typeof x === 'string' && small(x)))
      out[k] = v
    else if (
      typeof v === 'object' &&
      v !== null &&
      !Array.isArray(v) &&
      Object.keys(v).length <= 16 &&
      Object.values(v).every(x => typeof x === 'number')
    )
      out[k] = v
  }
  return out
}

// The bytes signed: the tag, then the content in a fixed order.
export const signedBytes = (c: CheckpointBody) =>
  utf8(
    CHECKPOINT_TAG +
      JSON.stringify([
        c.v,
        c.srv,
        c.frontier,
        c.count,
        c.recs,
        c.front,
        c.hdrs,
        c.sum,
        c.impl,
        c.signer,
        c.dev,
      ])
  )

// A checkpoint signed by the owner's device, and from rules 6 by the owner's identity.
export const signCheckpoint = (
  c: CheckpointBody,
  author: { ik: KeyPair; dk: KeyPair },
  rules: unknown
): Checkpoint => {
  const bytes = signedBytes(c)
  const cp: Checkpoint = { ...c, sig: b64u(sign(author.dk.sk, bytes)) }
  if (quantumRules(rules)) {
    cp.isig = b64u(hybridSign(author.ik.sk, bytes))
    cp.ikh = identityTexts(author.ik).h
  }
  return cp
}
