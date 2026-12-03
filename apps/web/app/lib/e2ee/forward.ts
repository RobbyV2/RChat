// Encrypted messages forwarded on: the original as its author's device signed it travels inside
// an encrypted forward, so the recipient checks who wrote it; and the reveal a plain forward or a
// report hands the server, which checks it against the stored commitment.
import { ed25519 } from '@noble/curves/ed25519.js'
import { int, obj, opt, str, type Infer } from '../schema'
import { b64u, cat, u32, unb64u } from './bytes'
import { parseInner, sigInput, type Inner, type SignedInner } from './envelope'

const ORIGINAL = obj({ inner: str(), aad: str(), sig: str(), signature_pub: str() })

// What an encrypted forward says about its source; `original` is the source as signed.
export const FORWARD = obj({
  author: str(),
  created_at: int(),
  origin: str(),
  original: opt(ORIGINAL),
})
export type Forward = Infer<typeof FORWARD>

export type Proof = SignedInner & { signaturePub: Uint8Array }

// The opened plaintext `u32(len) || inner || signature` the server checks a reveal against.
export const revealOf = (p: Pick<Proof, 'raw' | 'sig'>) =>
  b64u(cat(u32(p.raw.length), p.raw, p.sig))

// The forward of message `p` sent at `createdAt` (unix seconds) from `origin`. A forward of a
// forward keeps the first one's source. `fits` says whether the message still fits with the
// signed original inside; without it the recipient sees an unverified forward.
export const forwardOf = (
  p: Proof,
  createdAt: number,
  origin: string,
  fits: (f: Forward) => boolean
): Forward => {
  const earlier = FORWARD.parse(p.inner.fwd)
  if (earlier.ok) return earlier.value
  const base: Forward = { author: p.inner.from.u, created_at: createdAt, origin }
  const full: Forward = {
    ...base,
    original: {
      inner: b64u(p.raw),
      aad: b64u(p.aad),
      sig: b64u(p.sig),
      signature_pub: b64u(p.signaturePub),
    },
  }
  return fits(full) ? full : base
}

export interface CheckedForward {
  // The original author and time, and its text, when the original verifies.
  author: string | null
  created_at: number | null
  text: string | null
}

const UNVERIFIED: CheckedForward = { author: null, created_at: null, text: null }

// Checks the original inside forward `fwd` of a message whose text is `text`: signed by the
// device of its author that the directory lists with that key, and saying what the forward
// says. Anything else reads as an unverified forward.
export async function checkForward(
  fwd: unknown,
  text: string,
  signerOf: (username: string, device: string) => Promise<Uint8Array | null>
): Promise<CheckedForward> {
  const f = FORWARD.parse(fwd)
  if (!f.ok || !f.value.original) return UNVERIFIED
  const o = f.value.original
  const raw = unb64u(o.inner)
  const aad = unb64u(o.aad)
  const sig = unb64u(o.sig)
  const pub = unb64u(o.signature_pub)
  if (!raw || !aad || !sig || !pub || sig.length !== 64 || pub.length !== 32) return UNVERIFIED
  const inner: Inner | null = parseInner(raw)
  if (!inner || inner.k !== 'msg' || typeof inner.text !== 'string') return UNVERIFIED
  if (inner.from.u !== f.value.author || inner.text !== text) return UNVERIFIED
  const listed = await signerOf(inner.from.u, inner.from.d)
  if (!listed || b64u(listed) !== o.signature_pub) return UNVERIFIED
  let ok: boolean
  try {
    ok = ed25519.verify(sig, sigInput(aad, raw), pub)
  } catch {
    ok = false
  }
  return ok
    ? { author: inner.from.u, created_at: f.value.created_at, text: inner.text }
    : UNVERIFIED
}
