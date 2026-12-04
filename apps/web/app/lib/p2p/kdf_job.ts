import { argon2id } from '../crypto/kdf'
import { cryptoModule, ready } from '../crypto/load'

// The passphrase key, made as a job of the P2P worker (p2p.worker.ts), so the page stays usable
// for the seconds it can take and the work can be stopped at once. In: `{id, kdf, base}`, where
// `base` is where the built crypto module is served; out: `{id, key}` or `{id, err}`.
export interface KdfJob {
  id: number
  kdf: { password: Uint8Array; salt: Uint8Array; m: number; t: number; p: number }
  base: string
}

export type KdfReply = { id: number; key: Uint8Array } | { id: number; err: string }

export const runKdfJob = async ({ id, kdf, base }: KdfJob, post: (m: KdfReply) => void) => {
  const { password, salt, m, t, p } = kdf
  try {
    await ready(cryptoModule(base))
    post({ id, key: argon2id(password, salt, m, t, p, 32) })
  } catch (e) {
    post({ id, err: e instanceof Error ? e.message : String(e) })
  } finally {
    password.fill(0)
  }
}
