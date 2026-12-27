// Letter key bindings are signed by the account encryption identity. Only a
// versioned, encrypted backup item crosses the worker boundary.
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { LetterKeyBindingSchema, LetterKeySchema } from '../fed/gen/rchat/fed/v1/letters_pb'
import { sha256 } from '../crypto/hash'
import { b64u, cat, unb64u, utf8 } from './bytes'
import type { Mls } from './mls_client'
import { kemKeyText, verifyProfile } from './profile'

export type LetterDevice = Pick<Mls, 'newLetterKey' | 'signLetterKey' | 'openLetter'>
export type LetterItem = Awaited<ReturnType<LetterDevice['newLetterKey']>>
export const bytes = (text: string) => {
  const value = unb64u(text)
  if (!value) throw new Error('Invalid Letter data.')
  return value
}

export async function makeLetterPublication(
  device: LetterDevice,
  address: string,
  uid: string,
  now: number
) {
  const backup = await device.newLetterKey()
  const binding = toBinary(
    LetterKeyBindingSchema,
    create(LetterKeyBindingSchema, {
      user: address,
      uid,
      pub: bytes(backup.public),
      created: BigInt(now),
    })
  )
  const [aek, sig] = await device.signLetterKey(binding)
  const key = b64u(
    toBinary(
      LetterKeySchema,
      create(LetterKeySchema, { binding, aek: bytes(aek), sig: bytes(sig) })
    )
  )
  return { key, backup }
}

export function checkedBinding(encoded: string, address: string, now: number) {
  const { binding, aek, sig } = fromBinary(LetterKeySchema, bytes(encoded))
  const bound = fromBinary(LetterKeyBindingSchema, binding)
  if (
    bound.user !== address ||
    !bound.uid ||
    bound.created <= 0n ||
    bound.created > BigInt(now + 300) ||
    !kemKeyText(b64u(bound.pub)) ||
    !verifyProfile(aek, cat(utf8('rchat-letter-key2\0'), binding), sig)
  ) {
    throw new Error(`Couldn't verify the Letter key for ${address}.`)
  }
  return { aek: b64u(aek), ...bound }
}

// Retain the registration, the identity and a high-water mark for KEM rotations.
// A changed binding at an old timestamp is never a valid rotation.
export function pinLetterKey(
  key: ReturnType<typeof checkedBinding>,
  previous: string | null,
  verified: boolean
) {
  const identity = b64u(sha256(cat(bytes(key.aek), utf8(key.uid))))
  const current = b64u(sha256(key.pub))
  if (previous !== null) {
    const [old, at, k] = previous.split('.')
    if (
      (old !== identity && !verified) ||
      (old === identity &&
        (BigInt(at) > key.created || (BigInt(at) === key.created && k !== current)))
    )
      throw new Error(`The encryption key for ${key.user} changed. Verify it before sending.`)
  }
  return `${identity}.${key.created}.${current}`
}
