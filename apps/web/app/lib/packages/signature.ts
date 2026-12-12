import { toHex } from '../bytes'
import { sha256 } from '../crypto/hash'
import { ready } from '../crypto/load'
import { classical, keyOk, verify } from '../crypto/sig'
import { bytesOf, concat, utf8 } from '../p2p/canonical'
import { invalidLine, Refused, unavailable } from '../refusal'
import { lit, obj, str } from '../schema'
import { Sha256 } from '../sha256'
import { readCanonical } from './value'

const signature = obj({
  alg: lit('ed25519'),
  key: str({ min: 43, max: 43 }),
  sig: str({ min: 86, max: 86 }),
})

export interface PackageSigner {
  readonly key: string
  readonly fingerprint: string
}

export const digestHex = (bytes: Uint8Array) => new Sha256().update(bytes).hex()

export function checkFiles(
  files: ReadonlyMap<string, Uint8Array>,
  hashes: Record<string, string>,
  unsigned: readonly string[]
) {
  const signed = new Set(files.keys())
  for (const name of unsigned) signed.delete(name)
  for (const [name, hash] of Object.entries(hashes)) {
    const bytes = files.get(name)
    if (!bytes || !signed.delete(name) || digestHex(bytes) !== hash) return false
  }
  return signed.size === 0
}

export async function verifyManifest(
  bytes: Uint8Array,
  raw: Uint8Array,
  kind: 'plugin' | 'repo' | 'app'
): Promise<PackageSigner> {
  const signed = readCanonical(raw, signature, 64 * 1024)
  const key = signed && bytesOf(signed.key, 32)
  const sig = signed && bytesOf(signed.sig, 64)
  if (signed && key && sig) {
    try {
      await ready()
      const body = kind === 'app' ? bytes : concat(utf8(`rchat-${kind}-sig-v1\n`), sha256(bytes))
      const publicKey = classical(key)
      if (keyOk(publicKey) && verify(publicKey, body, classical(sig)).ok)
        return Object.freeze({ key: signed.key, fingerprint: toHex(sha256(key)).slice(0, 16) })
    } catch {
      throw new Refused(unavailable('crypto', 'Signature checks are unavailable on this device.'))
    }
  }
  throw new Refused(invalidLine('signature', 'The package signature could not be verified.'))
}
