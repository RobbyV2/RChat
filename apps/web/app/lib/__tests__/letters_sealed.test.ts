import { describe, expect, test } from 'bun:test'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import {
  LetterCoreSchema,
  LetterKeyBindingSchema,
  LetterKeySchema,
  SealedContentSchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { ensureCrypto } from './helpers/crypto'
import { kemPubOf, signWith, signaturePubOf } from '../e2ee/profile'
import { b64u, cat, unb64u, utf8 } from '../e2ee/bytes'
import { checkedBinding } from '../e2ee/letter_key'
import { buildSealed } from '../letters/seal_chain'
import { commitment, openContent, sealContent } from '../letters/seal_crypto'

await ensureCrypto()

describe('sealed hosted Letters', () => {
  test('the content commitment and ciphertext fail closed', () => {
    const key = new Uint8Array(32).fill(7)
    const content = create(SealedContentSchema, {
      subject: 'private',
      body: 'secret',
      files: [],
      keys: [],
    })
    const sealed = sealContent(content, key, new Uint8Array(12).fill(3))
    expect(openContent(key, commitment(key), sealed).body).toBe('secret')
    expect(() => openContent(new Uint8Array(32).fill(8), commitment(key), sealed)).toThrow(
      "This message can't be opened."
    )
  })

  test('a signed letter key is bound to its address and registration', () => {
    const aekSeed = new Uint8Array(32).fill(2)
    const binding = toBinary(
      LetterKeyBindingSchema,
      create(LetterKeyBindingSchema, {
        user: 'alice@example.test',
        uid: '7',
        pub: kemPubOf(new Uint8Array(32).fill(4)),
        created: 10n,
      })
    )
    const key = toBinary(
      LetterKeySchema,
      create(LetterKeySchema, {
        binding,
        aek: signaturePubOf(aekSeed),
        sig: signWith(aekSeed, cat(utf8('rchat-letter-key2\0'), binding)),
      })
    )
    expect(checkedBinding(b64u(key), 'alice@example.test', 10).uid).toBe('7')
    expect(() => checkedBinding(b64u(key), 'bob@example.test', 10)).toThrow()
  })

  test('the wire core carries no plaintext and creates one wrap per holder', () => {
    const pub = kemPubOf(new Uint8Array(32).fill(9))
    const made = buildSealed({
      author: 'alice@example.test',
      uid: '7',
      now: 10,
      to: ['bob@example.test'],
      cc: [],
      bcc: ['blind@example.test'],
      subject: 'private subject',
      body: 'private body',
      keys: new Map([
        ['alice@example.test', pub],
        ['bob@example.test', pub],
        ['blind@example.test', pub],
      ]),
      files: [],
    })
    const raw = unb64u(made.core)!
    const core = fromBinary(LetterCoreSchema, raw)
    expect(core.subject).toBe('')
    expect(core.body).toBe('')
    expect(core.kc).toHaveLength(32)
    expect(made.recipients).toHaveLength(3)
  })
})
