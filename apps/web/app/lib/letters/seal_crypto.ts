// Sealed Letters use RChat's h1 crypto roles throughout, including HPKE.
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'
import { open, seal } from '../crypto/aead'
import { hmac, sha256 } from '../crypto/hash'
import { hkdf } from '../crypto/kdf'
import { hpkeSeal } from '../crypto/kem'
import { roles } from '../crypto/load'
import { b64u, cat, utf8 } from '../e2ee/bytes'
import { bucket } from '../e2ee/envelope'
import {
  KeyWrapSchema,
  SealedContentSchema,
  type SealedContent,
} from '../fed/gen/rchat/fed/v1/letters_pb'

export const CANNOT_OPEN = "This message can't be opened."
const empty = new Uint8Array()
export const random = (n: number) => roles().randomBytes(n)
const derive = (key: Uint8Array, label: string) => hkdf('sha512', key, empty, utf8(label), 32)
export const blindKey = (key: Uint8Array) => derive(key, 'rchat-letter-blind1')
export const commitment = (key: Uint8Array) =>
  hmac('sha512', key, utf8('rchat-letter-kc1')).slice(0, 32)
export const objectId = (core: Uint8Array) => b64u(sha256(cat(utf8('rchat-letter2\0'), core)))
export const snapshotId = (core: Uint8Array) =>
  b64u(sha256(cat(utf8('rchat-letter-snap1\0'), core)))
export const wrapInfo = (id: string, address: string) =>
  utf8(`rchat-letter-wrap1\0${id}\0${address}`)
export const parentProof = (core: Uint8Array, user: string, uid: string) =>
  sha256(cat(utf8('rchat-letter-pp2\0'), core, utf8(`\0${user}\0${uid}`)))

export function wrapContentKey(pub: Uint8Array, id: string, address: string, k: Uint8Array) {
  const wrap = hpkeSeal(pub, wrapInfo(id, address), empty, k)
  if ('refused' in wrap) throw new Error(`Couldn't encrypt for ${address}.`)
  const record = create(KeyWrapSchema, { object: id, key: b64u(pub), wrap })
  return { address, wrap: b64u(toBinary(KeyWrapSchema, record)) }
}

// Unknown length-delimited fields preserve standard protobuf decoding and
// fill out the same buckets as encrypted DMs. Split at varint size boundaries.
function padded(data: Uint8Array) {
  const target = bucket('standard', data.length + 2)
  if (!target)
    throw new Error('This sealed letter is too large. Shorten the text or the shared path.')
  const gap = target - data.length
  const filler = (n: number) =>
    new BinaryWriter().tag(15, WireType.LengthDelimited).bytes(new Uint8Array(n)).finish()
  // One tag byte plus the length varint. At a varint transition a single
  // field can't hit the target, so add an empty field and use the shorter size.
  if (gap === 130 || gap === 16_387)
    return cat(data, filler(0), filler(gap - (gap === 130 ? 4 : 5)))
  return cat(data, filler(gap - (gap <= 129 ? 2 : gap <= 16_386 ? 3 : 4)))
}

export function sealContent(content: SealedContent, key: Uint8Array, nonce = random(12)) {
  const plain = padded(toBinary(SealedContentSchema, content))
  return cat(nonce, seal('aes256gcm', derive(key, 'rchat-letter-enc1'), nonce, empty, plain))
}

export function openContent(key: Uint8Array, kc: Uint8Array, sealed: Uint8Array) {
  if (
    key.length !== 32 ||
    kc.length !== 32 ||
    bucket('standard', sealed.length - 28) !== sealed.length - 28 ||
    !commitment(key).every((x, i) => kc[i] === x)
  )
    throw new Error(CANNOT_OPEN)
  const plain = open(
    'aes256gcm',
    derive(key, 'rchat-letter-enc1'),
    sealed.subarray(0, 12),
    empty,
    sealed.subarray(12)
  )
  if (!plain) throw new Error(CANNOT_OPEN)
  const inner = fromBinary(SealedContentSchema, plain, { readUnknownFields: false })
  if (
    [...inner.subject].length > 200 ||
    [...inner.body].length > 20000 ||
    inner.keys.length > 199 ||
    inner.files.length > 10
  )
    throw new Error(CANNOT_OPEN)
  return inner
}
