// Call keys worked out the way a device works them out, for test devices that stand in for the
// encryption module.
import { hkdfExpand } from '../../crypto/kdf'
import { cat, lp, u32, u8 } from '../../e2ee/bytes'
import type { Scope } from '../../e2ee/envelope'

export const callSecret = (
  callRoot: Uint8Array,
  scope: Scope,
  callId: Uint8Array,
  modeSeq: number
): Uint8Array =>
  hkdfExpand('sha256', callRoot, cat(lp('rchat sframe v1'), lp(scope), callId, u32(modeSeq)), 32)

export const frameKeyBytes = (
  secret: Uint8Array,
  leaf: number,
  source: number,
  instance: Uint8Array
): Uint8Array<ArrayBuffer> =>
  new Uint8Array(
    hkdfExpand(
      'sha256',
      secret,
      cat(lp('rchat sframe key v2'), u32(leaf), u8(source), instance),
      16
    )
  )
