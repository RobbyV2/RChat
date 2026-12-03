import { describe as group, expect, test } from 'bun:test'
import { open, seal } from '../crypto/aead'
import { digest, hmac, sha256, sha256Parts, sha384, sha512 } from '../crypto/hash'
import { hkdf, hkdfExpand, hkdfExtract, roleSeed } from '../crypto/kdf'
import {
  decapsulate,
  decapsulator,
  encapsulate,
  ephemeral,
  hpkeOpen,
  hpkeSeal,
} from '../crypto/kem'
import { keyStore } from '../crypto/keystore'
import { roles } from '../crypto/load'
import { classical, isRefused, pinned, signer, verify, verifyCofactored } from '../crypto/sig'
import {
  AEAD,
  HASH,
  NONCE_LEN,
  REFUSALS,
  SUITE,
  described,
  refusalOf,
  suiteOf,
} from '../crypto/suite'
import { CRYPTO_POINTS, TOOLKIT_LIMITS, toolkit } from '../crypto/toolkit'

const utf8 = (text: string) => new TextEncoder().encode(text)
const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
const unhex = (text: string) =>
  Uint8Array.from(text.match(/../g) ?? [], byte => Number.parseInt(byte, 16))
const filled = (n: number, len = 32) => new Uint8Array(len).fill(n)

group('the ids the client names', () => {
  test('are the ones the module describes', () => {
    const about = described()
    expect(Object.fromEntries(about.suites.map(s => [s.name, s.id]))).toEqual(SUITE)
    expect(about.default).toBe(SUITE.h1)
    expect(about.hashes).toEqual(HASH)
    expect(about.aeads).toEqual(AEAD)
    expect(about.refusals).toEqual([...REFUSALS])
    expect(suiteOf(Uint8Array.of(SUITE.h1, 0))?.name).toBe('h1')
    expect(suiteOf(Uint8Array.of(9))).toBe(null)
    expect(refusalOf(new Error('downgrade'))).toBe('downgrade')
    expect(refusalOf(new Error('offline'))).toBe(null)
  })
})

group('hashes and derivations', () => {
  test('give the published answers', () => {
    const abc = utf8('abc')
    expect(hex(sha256(abc))).toBe(
      'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
    )
    expect(hex(sha384(abc)).slice(0, 32)).toBe('cb00753f45a35e8bb5a03d699ac65007')
    expect(hex(sha512(abc)).slice(0, 32)).toBe('ddaf35a193617abacc417349ae204131')
    expect(hex(digest('sha256', abc))).toBe(hex(sha256(abc)))
    expect(hex(sha256Parts().update(utf8('a')).update(utf8('bc')).digest())).toBe(hex(sha256(abc)))
    // RFC 4231, case 2.
    expect(hex(hmac('sha256', utf8('Jefe'), utf8('what do ya want for nothing?')))).toBe(
      '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843'
    )
    // RFC 5869, case 1.
    const ikm = filled(0x0b, 22)
    const [salt, info] = [unhex('000102030405060708090a0b0c'), unhex('f0f1f2f3f4f5f6f7f8f9')]
    const okm =
      '3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865'
    expect(hex(hkdf('sha256', ikm, salt, info, 42))).toBe(okm)
    expect(hex(hkdfExpand('sha256', hkdfExtract('sha256', salt, ikm), info, 42))).toBe(okm)
    expect(hex(roleSeed(filled(1), 'a'))).not.toBe(hex(roleSeed(filled(1), 'b')))
  })
})

group('ciphers', () => {
  test('open what they sealed, and nothing changed', () => {
    for (const cipher of ['aes256gcm', 'xchacha20poly1305'] as const) {
      const [key, nonce, aad] = [filled(1), filled(2, NONCE_LEN[cipher]), utf8('aad')]
      const sealed = seal(cipher, key, nonce, aad, utf8('plain'))
      expect(open(cipher, key, nonce, aad, sealed)).toEqual(utf8('plain'))
      expect(open(cipher, key, nonce, utf8('other'), sealed)).toBe(null)
      expect(open(cipher, filled(3), nonce, aad, sealed)).toBe(null)
      expect(() => open(cipher, key, nonce.subarray(1), aad, sealed)).toThrow('length')
    }
  })
})

group('signatures', () => {
  test('a check gives proof or the refusal', () => {
    const key = signer(SUITE.h1, filled(4))
    const [msg, sig] = [utf8('m'), key.sign(utf8('m'))]
    const good = verify(key.publicKey(), msg, sig)
    expect(good.ok && good.verified.suite).toBe(SUITE.h1)
    expect(verify(key.publicKey(), utf8('n'), sig)).toEqual({ ok: false, reason: 'invalid' })
    expect(verifyCofactored(key.publicKey(), msg, sig)).toEqual({
      ok: false,
      reason: 'unsupported',
    })
    const old = signer(SUITE.c1, filled(4))
    expect(hex(old.publicKey())).toBe(hex(classical(old.publicKey().subarray(1))))
    expect(verifyCofactored(old.publicKey(), msg, old.sign(msg)).ok).toBe(true)
    key.free()
    old.free()
  })

  test('a pinned identity moves to its hybrid key and refuses the classical one after', () => {
    const [seed, context, msg] = [filled(5), utf8('a room'), utf8('m')]
    const old = signer(SUITE.c1, seed)
    const next = signer(SUITE.h1, seed)
    const before = old.publicKey()
    expect(pinned.verify(before, msg, old.sign(msg)).ok).toBe(true)
    const after = pinned.upgrade(before, context, pinned.statement(context, seed))
    if (isRefused(after)) throw new Error(after.refused)
    expect(hex(after)).toBe(hex(next.publicKey()))
    expect(pinned.verify(after, msg, next.sign(msg)).ok).toBe(true)
    expect(pinned.verify(after, msg, old.sign(msg))).toEqual({ ok: false, reason: 'downgrade' })
    expect(pinned.verifyCofactored(after, msg, old.sign(msg))).toEqual({
      ok: false,
      reason: 'downgrade',
    })
    expect(pinned.upgrade(after, context, pinned.statement(context, seed))).toEqual({
      refused: 'downgrade',
    })
    expect(pinned.upgrade(before, utf8('another room'), pinned.statement(context, seed))).toEqual({
      refused: 'invalid',
    })
    old.free()
    next.free()
  })
})

group('key exchange and sealing', () => {
  test('both sides hold one secret, and sealed bytes open for the key alone', () => {
    for (const suite of [SUITE.c1, SUITE.h1]) {
      const key = decapsulator(suite, filled(6))
      const sent = encapsulate(key.publicKey())
      if (isRefused(sent)) throw new Error(sent.refused)
      expect(decapsulate(key, sent.ciphertext)).toEqual(sent.secret)
      key.free()
    }
    const key = ephemeral(SUITE.h1)
    const other = decapsulator(SUITE.h1, filled(7))
    const sealed = hpkeSeal(key.publicKey(), utf8('info'), utf8('aad'), utf8('plain'))
    if (isRefused(sealed)) throw new Error(sealed.refused)
    expect(hpkeOpen(key, utf8('info'), utf8('aad'), sealed)).toEqual(utf8('plain'))
    expect(hpkeOpen(other, utf8('info'), utf8('aad'), sealed)).toEqual({ refused: 'invalid' })
    expect(encapsulate(Uint8Array.of(9, 1, 2))).toEqual({ refused: 'unknown-suite' })
    const classicalKey = decapsulator(SUITE.c1, filled(8))
    expect(hpkeSeal(classicalKey.publicKey(), utf8(''), utf8(''), utf8('x'))).toEqual({
      refused: 'unsupported',
    })
    key.free()
    other.free()
    classicalKey.free()
  })
})

group('the toolkit', () => {
  const value = (result: ReturnType<ReturnType<typeof toolkit>['call']>) => {
    if (!result.ok) throw new Error(result.reason.kind)
    return result.value
  }
  const refused = (result: ReturnType<ReturnType<typeof toolkit>['call']>) =>
    result.ok ? null : result.reason.kind

  test('names its points with a version', () => {
    expect(CRYPTO_POINTS.every(point => /^wasm\.crypto\.[a-z_]+@1$/.test(point))).toBe(true)
    expect(new Set(CRYPTO_POINTS).size).toBe(CRYPTO_POINTS.length)
    const kit = toolkit(keyStore())
    expect(refused(kit.call('wasm.crypto.sign@2', {}))).toBe('unknown-point')
    expect(refused(kit.call('wasm.crypto.hash@1', null))).toBe('bad-input')
    expect(refused(kit.call('wasm.crypto.hash@1', { alg: 'md5', data: utf8('x') }))).toBe(
      'bad-input'
    )
  })

  test('hashes, derives and gives randomness', () => {
    const kit = toolkit(keyStore())
    const hashed = value(kit.call('wasm.crypto.hash@1', { alg: 'sha256', data: utf8('abc') }))
    expect(hex(hashed.digest as Uint8Array)).toBe(hex(sha256(utf8('abc'))))
    const a = value(kit.call('wasm.crypto.random@1', { len: 32 })).bytes as Uint8Array
    const b = value(kit.call('wasm.crypto.random@1', { len: 32 })).bytes as Uint8Array
    expect([a.length, hex(a) === hex(b)]).toEqual([32, false])
    expect(refused(kit.call('wasm.crypto.random@1', { len: TOOLKIT_LIMITS.random + 1 }))).toBe(
      'bad-input'
    )
    const derived = value(
      kit.call('wasm.crypto.kdf@1', { alg: 'sha256', ikm: filled(1), info: utf8('i'), len: 16 })
    ).bytes as Uint8Array
    expect(hex(derived)).toBe(hex(hkdf('sha256', filled(1), new Uint8Array(0), utf8('i'), 16)))
  })

  test('signs with a held key and never gives the secret out', () => {
    const store = keyStore()
    const kit = toolkit(store)
    const made = value(kit.call('wasm.crypto.sign_generate@1', {}))
    expect(Object.keys(made).sort()).toEqual(['key', 'public'])
    expect((made.public as Uint8Array)[0]).toBe(SUITE.h1)
    const msg = utf8('a package message')
    const { sig } = value(kit.call('wasm.crypto.sign@1', { key: made.key, msg }))
    expect(value(kit.call('wasm.crypto.verify@1', { public: made.public, msg, sig }))).toEqual({
      suite: SUITE.h1,
    })
    expect(
      refused(kit.call('wasm.crypto.verify@1', { public: made.public, msg: utf8('other'), sig }))
    ).toBe('invalid')
    expect(refused(kit.call('wasm.crypto.sign@1', { key: 'k_unknown', msg }))).toBe('no-key')
    const classicalKey = value(kit.call('wasm.crypto.sign_generate@1', { suite: SUITE.c1 }))
    expect((classicalKey.public as Uint8Array).length).toBe(33)
    expect(refused(kit.call('wasm.crypto.sign_generate@1', { suite: 9 }))).toBe('bad-input')
    // Another package's store does not know the handle.
    expect(refused(toolkit(keyStore()).call('wasm.crypto.sign@1', { key: made.key, msg }))).toBe(
      'no-key'
    )
    expect(value(kit.call('wasm.crypto.forget@1', { key: made.key }))).toEqual({ forgotten: true })
    expect(refused(kit.call('wasm.crypto.sign@1', { key: made.key, msg }))).toBe('no-key')
  })

  test('two packages agree on a key and exchange sealed messages', () => {
    const [alice, bob] = [toolkit(keyStore()), toolkit(keyStore())]
    const bobKey = value(bob.call('wasm.crypto.kem_generate@1', {}))
    const sent = value(alice.call('wasm.crypto.kem_encapsulate@1', { public: bobKey.public }))
    const got = value(
      bob.call('wasm.crypto.kem_decapsulate@1', { key: bobKey.key, ciphertext: sent.ciphertext })
    )
    const info = utf8('session 1')
    const aliceKey = value(alice.call('wasm.crypto.kdf@1', { key: sent.key, info })).key
    const bobSession = value(bob.call('wasm.crypto.kdf@1', { key: got.key, info })).key
    const aad = utf8('header')
    const plain = utf8('over any transport')
    const { sealed } = value(alice.call('wasm.crypto.seal@1', { key: aliceKey, aad, plain }))
    expect(value(bob.call('wasm.crypto.open@1', { key: bobSession, aad, sealed })).plain).toEqual(
      plain
    )
    const again = value(alice.call('wasm.crypto.seal@1', { key: aliceKey, aad, plain })).sealed
    expect(hex(again as Uint8Array)).not.toBe(hex(sealed as Uint8Array))
    expect(refused(bob.call('wasm.crypto.open@1', { key: bobSession, sealed }))).toBe('invalid')
    const other = value(bob.call('wasm.crypto.kdf@1', { key: got.key, info: utf8('session 2') }))
    expect(refused(bob.call('wasm.crypto.open@1', { key: other.key, aad, sealed }))).toBe('invalid')
    expect(refused(bob.call('wasm.crypto.open@1', { key: bobKey.key, aad, sealed }))).toBe('no-key')

    const one = value(alice.call('wasm.crypto.hpke_seal@1', { public: bobKey.public, plain }))
    expect(
      value(bob.call('wasm.crypto.hpke_open@1', { key: bobKey.key, sealed: one.sealed }))
    ).toEqual({ plain })
    expect(
      refused(bob.call('wasm.crypto.hpke_open@1', { key: bobKey.key, sealed: one.sealed, aad }))
    ).toBe('invalid')
  })

  test('a store keeps to its size and restores what the host saved', () => {
    const small = keyStore([], 2)
    const kit = toolkit(small)
    const first = value(kit.call('wasm.crypto.sign_generate@1', {}))
    value(kit.call('wasm.crypto.kem_generate@1', {}))
    expect(refused(kit.call('wasm.crypto.sign_generate@1', {}))).toBe('full')
    const saved = small.records()
    expect(saved.map(r => [r.kind, r.suite, r.secret.length])).toEqual([
      ['sign', SUITE.h1, 32],
      ['kem', SUITE.h1, 32],
    ])
    const restored = toolkit(keyStore(saved))
    const msg = utf8('after a restart')
    const { sig } = value(restored.call('wasm.crypto.sign@1', { key: first.key, msg }))
    expect(verify(first.public as Uint8Array, msg, sig as Uint8Array).ok).toBe(true)
  })

  test('refuses an input over the size limit', () => {
    const kit = toolkit(keyStore())
    const big = new Uint8Array(TOOLKIT_LIMITS.input + 1)
    expect(refused(kit.call('wasm.crypto.hash@1', { alg: 'sha256', data: big }))).toBe('bad-input')
    expect(roles().randomBytes(1).length).toBe(1)
  })
})
