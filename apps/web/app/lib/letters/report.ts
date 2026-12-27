import { b64u } from '../e2ee/bytes'

/** The disclosure a moderator can verify against the exact stored sealed core. */
export interface SealedLetterEvidence {
  core: string
  key: string
  note: string
}

export const sealedEvidence = (
  core: Uint8Array,
  key: Uint8Array,
  note: string
): SealedLetterEvidence => ({
  core: b64u(core),
  key: b64u(key),
  note,
})
