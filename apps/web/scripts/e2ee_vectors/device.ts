// What the browser's encryption code makes of fixed inputs: device fingerprints. Every key comes
// from a fixed seed, so these are made again on every run and must come out the same; the
// file's other sections are frozen (files.ts).
import { b64u } from '../../app/lib/e2ee/bytes'
import { deviceFingerprint } from '../../app/lib/e2ee/devices'
import { signaturePubOf } from '../../app/lib/e2ee/profile'

const seed = (n: number) => new Uint8Array(32).fill(n)
const pub = (n: number) => b64u(signaturePubOf(seed(n)))

export const deviceVectors = async () => ({
  v: 1,
  fingerprint: [pub(21), pub(23), b64u(seed(5)), 'not+base64url'].map(k => ({
    signature_pub: k,
    fingerprint: deviceFingerprint(k),
  })),
})
