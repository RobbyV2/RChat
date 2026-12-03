// What an encryption keys file holds once opened: every epoch a device kept, its trust store and,
// when asked, the account's key. It is sealed and opened in the worker under the key the file's
// password makes on the page, so no secret it holds reaches the page.
import { anything, arr, int, obj, opt, str, type Infer } from '../schema'

// Most epoch runs and trust records one file takes.
export const KEYS_RUNS_MAX = 100_000
export const KEYS_TRUST_MAX = 10_000

export const KEYS = obj({
  v: int(),
  username: str(),
  epochs: arr(anything, { max: KEYS_RUNS_MAX }),
  trust: arr(anything, { max: KEYS_TRUST_MAX }),
  identity_sk: opt(str()),
  identity_seq: opt(int()),
})
export type KeysPayload = Infer<typeof KEYS>

// What an import kept: epochs this device didn't have, trust records taken, and whether the
// account's key came with it and was installed (`kept`: this device keeps its own, or the file's
// key isn't the account's current one).
export interface KeysImported {
  epochs: number
  trust: number
  identity: 'kept' | 'imported' | 'none'
}

export const sealBox = async (
  key: CryptoKey,
  iv: Uint8Array,
  aad: Uint8Array,
  plain: Uint8Array
): Promise<Uint8Array> =>
  new Uint8Array(
    await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: iv.slice().buffer, additionalData: aad.slice().buffer },
      key,
      plain.slice().buffer
    )
  )

// What `sealBox` sealed; null when `key` or `aad` doesn't open it.
export const openBox = async (
  key: CryptoKey,
  iv: Uint8Array,
  aad: Uint8Array,
  ct: Uint8Array
): Promise<Uint8Array | null> => {
  try {
    return new Uint8Array(
      await crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: iv.slice().buffer, additionalData: aad.slice().buffer },
        key,
        ct.slice().buffer
      )
    )
  } catch {
    return null
  }
}
