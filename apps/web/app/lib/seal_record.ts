// Sealed records, framed by the crypto module as the instance frames them. Version 1 is the
// instance's; version 2 is a device's (AES-256-GCM), which this module seals and opens. The
// device key stays in WebCrypto: the cipher runs here, the framing and associated data come
// from the module.
import { roles } from './crypto/load'

export const SERVER_RECORD = 1
export const DEVICE_RECORD = 2

export interface RecordHeader {
  version: number
  keyId: number
  nonceLen: number
}

interface Read extends RecordHeader {
  nonce: Uint8Array
  sealed: Uint8Array
}

const read = (record: Uint8Array): Read | null => {
  const at = roles().recordHeader(record)
  if (!at) return null
  const [version, keyId, nonceAt, sealedAt] = at
  return {
    version,
    keyId,
    nonceLen: sealedAt - nonceAt,
    nonce: record.subarray(nonceAt, sealedAt),
    sealed: record.subarray(sealedAt),
  }
}

// "rchat-dev1\0" store "\0" key "\0" room
export const deviceAad = (store: string, key: string, room: string): Uint8Array =>
  roles().deviceAad(store, key, room)

// The header of a sealed record, or null for bytes that are not one.
export function recordHeader(record: Uint8Array): RecordHeader | null {
  const head = read(record)
  return head && { version: head.version, keyId: head.keyId, nonceLen: head.nonceLen }
}

const buffer = (bytes: Uint8Array) =>
  bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer

export async function sealDevice(
  key: CryptoKey,
  keyId: number,
  aad: Uint8Array,
  plain: Uint8Array,
  nonce: Uint8Array = roles().deviceNonce()
): Promise<Uint8Array> {
  const sealed = await crypto.subtle.encrypt(
    { name: 'AES-GCM', iv: buffer(nonce), additionalData: buffer(aad), tagLength: 128 },
    key,
    buffer(plain)
  )
  return roles().deviceRecord(keyId, nonce, new Uint8Array(sealed))
}

// The plaintext of a device record, or null when the key, the associated data or the bytes do
// not match.
export async function openDevice(
  key: CryptoKey,
  aad: Uint8Array,
  record: Uint8Array
): Promise<Uint8Array | null> {
  const head = read(record)
  if (head?.version !== DEVICE_RECORD) return null
  try {
    const plain = await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: buffer(head.nonce), additionalData: buffer(aad), tagLength: 128 },
      key,
      buffer(head.sealed)
    )
    return new Uint8Array(plain)
  } catch {
    return null
  }
}

// The key a device's search rows are made with, from its device key: AES-GCM over zeros under a
// fixed nonce, so the same device key always gives the same search key and the device key never
// leaves WebCrypto. It is kept in memory only.
const utf8 = new TextEncoder()
const SEARCH_NONCE = utf8.encode('rchat-srch1\0')
const SEARCH_LABEL = utf8.encode('rchat-search1')

export async function deviceSearchKey(key: CryptoKey): Promise<Uint8Array> {
  const out = await crypto.subtle.encrypt(
    {
      name: 'AES-GCM',
      iv: buffer(SEARCH_NONCE),
      additionalData: buffer(SEARCH_LABEL),
      tagLength: 128,
    },
    key,
    new ArrayBuffer(32)
  )
  return new Uint8Array(out).slice(0, 32)
}
