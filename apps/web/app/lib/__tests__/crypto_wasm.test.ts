import { afterEach, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { type CryptoModule, NO_CRYPTO, loaded, ready, roles, unload } from '../crypto/load'
import { cryptoJs, cryptoWasm } from './helpers/crypto'
import { wasmBuild } from './helpers/perms'

const vectors = <T>(name: string) =>
  JSON.parse(
    readFileSync(
      fileURLToPath(
        new URL(`../../../../../crates/crypto/tests/vectors/${name}.json`, import.meta.url)
      ),
      'utf8'
    )
  ) as T

const unhex = (text: string) =>
  Uint8Array.from(text.match(/../g) ?? [], byte => Number.parseInt(byte, 16))
const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
const tagged = (suite: number, raw: string) => unhex(suite.toString(16).padStart(2, '0') + raw)
const refusal = (step: () => unknown) => {
  try {
    step()
    return null
  } catch (e) {
    return e instanceof Error ? e.message : String(e)
  }
}

interface Signed {
  seed: string
  public: string
  msg: string
  sig: string
}
interface KemCase {
  seed: string
  public: string
  ciphertext: string
  secret: string
}
interface Classical {
  sign: Signed[]
  verify: {
    name: string
    public: string
    msg: string
    sig: string
    strict: boolean
    cofactored: boolean
  }[]
  kem: KemCase[]
  kem_refused: string[]
}
interface Hybrid {
  sign: Signed[]
  verify: {
    public: string
    msg: string
    sig: string
    cases: { name: string; public?: string; sig?: string; flip?: number; ok: boolean }[]
  }
  hpke: { seed: string; info: string; aad: string; sealed: string; plain: string }[]
  upgrade: {
    seed: string
    context: string
    classical: string
    hybrid: string
    by_classical: string
    by_hybrid: string
  }[]
}
interface Symmetric {
  digest: { hash: string; msg: string; digest: string }[]
  hmac: { hash: string; key: string; msg: string; mac: string }[]
  hkdf: { hash: string; ikm: string; salt: string; info: string; len: number; okm: string }[]
  aead: { aead: string; key: string; nonce: string; aad: string; plain: string; sealed: string }[]
  argon2id: {
    password: string
    salt: string
    memory_kib: number
    passes: number
    lanes: number
    len: number
    okm: string
  }[]
  role_seed: { seed: string; label: string; out: string }[]
}
interface Described {
  version: string
  default: number
  suites: {
    id: number
    name: string
    writes: boolean
    hpke: boolean
    verifyingKey: number
    signature: number
    encapsulationKey: number
    ciphertext: number
  }[]
  hashes: Record<string, number>
  aeads: Record<string, number>
  refusals: string[]
}

const C1 = 1
const H1 = 2

const builds: [string, () => Promise<CryptoModule>][] = [
  ['WebAssembly', cryptoWasm],
  ['JavaScript', cryptoJs],
]

for (const [name, build] of builds)
  describe(`the crypto module as ${name}`, () => {
    const described = async () => {
      const mod = await build()
      const about = JSON.parse(mod.describe()) as Described
      const code = (name: string) => about.refusals.indexOf(name) + 1
      return { mod, about, code }
    }

    test('describes its suites, ids and refusals', async () => {
      const { about } = await described()
      expect(about.default).toBe(H1)
      expect(about.suites.map(s => [s.id, s.name, s.writes, s.hpke])).toEqual([
        [C1, 'c1', false, false],
        [H1, 'h1', true, true],
      ])
      expect(about.suites.map(s => [s.verifyingKey, s.signature])).toEqual([
        [32, 64],
        [1984, 3373],
      ])
      expect(about.suites.map(s => [s.encapsulationKey, s.ciphertext])).toEqual([
        [32, 32],
        [1216, 1120],
      ])
      expect(about.hashes).toEqual({ sha256: 1, sha384: 2, sha512: 3 })
      expect(about.aeads).toEqual({ aes256gcm: 1, xchacha20poly1305: 2 })
      expect(about.refusals).toEqual([
        'unknown-suite',
        'malformed',
        'unsupported',
        'invalid',
        'downgrade',
        'length',
        'random',
      ])
    })

    test('signs and verifies the classical suite as the published answers say', async () => {
      const { mod, code } = await described()
      const c1 = vectors<Classical>('c1')
      for (const v of c1.sign) {
        const key = new mod.Signer(C1, unhex(v.seed))
        expect(hex(key.publicKey())).toBe(`01${v.public}`)
        expect(hex(key.sign(unhex(v.msg)))).toBe(`01${v.sig}`)
        key.free()
      }
      for (const v of c1.verify) {
        const args = [tagged(C1, v.public), unhex(v.msg), tagged(C1, v.sig)] as const
        expect([v.name, mod.verify(...args) === 0]).toEqual([v.name, v.strict])
        expect([v.name, mod.verifyCofactored(...args) === 0]).toEqual([v.name, v.cofactored])
      }
      const [first] = c1.sign
      expect(
        mod.verify(tagged(C1, first.public), unhex(`${first.msg}00`), tagged(C1, first.sig))
      ).toBe(code('invalid'))
      expect(mod.verify(tagged(7, first.public), unhex(first.msg), tagged(C1, first.sig))).toBe(
        code('unknown-suite')
      )
    })

    test('exchanges secrets under both suites as the published answers say', async () => {
      const { mod } = await described()
      const c1 = vectors<Classical>('c1')
      const wing = vectors<{ cases: KemCase[] }>('x_wing')
      for (const [suite, cases] of [
        [C1, c1.kem],
        [H1, wing.cases],
      ] as const)
        for (const v of cases) {
          const key = new mod.Decapsulator(suite, unhex(v.seed))
          expect(hex(key.publicKey())).toBe(hex(tagged(suite, v.public)))
          expect(hex(key.decapsulate(tagged(suite, v.ciphertext)))).toBe(v.secret)
          const sent = mod.encapsulate(key.publicKey())
          expect(hex(key.decapsulate(sent.subarray(32)))).toBe(hex(sent.subarray(0, 32)))
          expect(hex(mod.encapsulate(key.publicKey()))).not.toBe(hex(sent))
          key.free()
        }
      const key = new mod.Decapsulator(C1, unhex(c1.kem[0].seed))
      for (const point of c1.kem_refused) {
        expect(refusal(() => key.decapsulate(tagged(C1, point)))).toBe('invalid')
        expect(refusal(() => mod.encapsulate(tagged(C1, point)))).toBe('invalid')
      }
      expect(refusal(() => key.decapsulate(tagged(H1, wing.cases[0].ciphertext)))).toBe(
        'unsupported'
      )
      key.free()
      const once = mod.Decapsulator.ephemeral(H1)
      const sent = mod.encapsulate(once.publicKey())
      expect(hex(once.decapsulate(sent.subarray(32)))).toBe(hex(sent.subarray(0, 32)))
      once.free()
    })

    test('signs the hybrid suite to the pinned bytes and verifies only whole signatures', async () => {
      const { mod } = await described()
      const h1 = vectors<Hybrid>('h1')
      for (const v of h1.sign) {
        const key = new mod.Signer(H1, unhex(v.seed))
        expect(hex(key.publicKey())).toBe(v.public)
        expect(hex(key.sign(unhex(v.msg)))).toBe(v.sig)
        expect(mod.verify(unhex(v.public), unhex(v.msg), unhex(v.sig))).toBe(0)
        key.free()
      }
      const { cases, msg, ...base } = h1.verify
      for (const v of cases) {
        const sig = unhex(v.sig ?? base.sig)
        if (v.flip !== undefined) sig[v.flip] ^= 1
        const ok = mod.verify(unhex(v.public ?? base.public), unhex(msg), sig) === 0
        expect([v.name, ok]).toEqual([v.name, v.ok])
      }
    })

    test('opens what another implementation sealed, and its own', async () => {
      const { mod } = await described()
      for (const v of vectors<Hybrid>('h1').hpke) {
        const key = new mod.Decapsulator(H1, unhex(v.seed))
        const [info, aad] = [unhex(v.info), unhex(v.aad)]
        expect(hex(key.hpkeOpen(info, aad, unhex(v.sealed)))).toBe(v.plain)
        const sealed = mod.hpkeSeal(key.publicKey(), info, aad, unhex(v.plain))
        expect(hex(key.hpkeOpen(info, aad, sealed))).toBe(v.plain)
        expect(refusal(() => key.hpkeOpen(unhex('00'), aad, sealed))).toBe('invalid')
        key.free()
      }
      const classical = new mod.Decapsulator(C1, new Uint8Array(32).fill(1))
      expect(
        refusal(() =>
          mod.hpkeSeal(classical.publicKey(), new Uint8Array(), new Uint8Array(), new Uint8Array())
        )
      ).toBe('unsupported')
      classical.free()
    })

    test('an upgraded identity refuses classical signatures', async () => {
      const { mod, code } = await described()
      for (const v of vectors<Hybrid>('h1').upgrade) {
        const [seed, context, classical] = [unhex(v.seed), unhex(v.context), unhex(v.classical)]
        const statement = mod.upgradeStatement(context, seed)
        expect(hex(statement)).toBe(v.hybrid + v.by_classical + v.by_hybrid)
        const msg = unhex('6d')
        const old = new mod.Signer(C1, seed)
        const oldSig = old.sign(msg)
        old.free()
        expect(mod.pinnedVerify(classical, msg, oldSig)).toBe(0)
        expect(mod.pinnedVerifyCofactored(classical, msg, oldSig)).toBe(0)
        const pinned = mod.pinnedUpgrade(classical, context, statement)
        expect(hex(pinned)).toBe(v.hybrid)
        const next = new mod.Signer(H1, seed)
        expect(mod.pinnedVerify(pinned, msg, next.sign(msg))).toBe(0)
        next.free()
        expect(mod.pinnedVerify(pinned, msg, oldSig)).toBe(code('downgrade'))
        expect(mod.pinnedVerifyCofactored(pinned, msg, oldSig)).toBe(code('downgrade'))
        expect(refusal(() => mod.pinnedUpgrade(pinned, context, statement))).toBe('downgrade')
        expect(refusal(() => mod.pinnedUpgrade(classical, unhex('00'), statement))).toBe('invalid')
      }
    })

    test('hashes, derives and encrypts as the published answers say', async () => {
      const { mod, about } = await described()
      const sym = vectors<Symmetric>('symmetric')
      for (const v of sym.digest)
        expect(hex(mod.digest(about.hashes[v.hash], unhex(v.msg)))).toBe(v.digest)
      for (const v of sym.hmac)
        expect(hex(mod.hmac(about.hashes[v.hash], unhex(v.key), unhex(v.msg)))).toBe(v.mac)
      for (const v of sym.hkdf) {
        const alg = about.hashes[v.hash]
        const [ikm, salt, info] = [unhex(v.ikm), unhex(v.salt), unhex(v.info)]
        expect(hex(mod.hkdf(alg, ikm, salt, info, v.len))).toBe(v.okm)
        expect(hex(mod.hkdfExpand(alg, mod.hkdfExtract(alg, salt, ikm), info, v.len))).toBe(v.okm)
      }
      const ciphers: Record<string, number> = {
        'aes-256-gcm': about.aeads.aes256gcm,
        'xchacha20-poly1305': about.aeads.xchacha20poly1305,
      }
      for (const v of sym.aead) {
        const [key, nonce, aad] = [unhex(v.key), unhex(v.nonce), unhex(v.aad)]
        const cipher = ciphers[v.aead]
        expect(hex(mod.aeadSeal(cipher, key, nonce, aad, unhex(v.plain)))).toBe(v.sealed)
        expect(hex(mod.aeadOpen(cipher, key, nonce, aad, unhex(v.sealed)))).toBe(v.plain)
        const changed = unhex(v.sealed)
        changed[0] ^= 1
        expect(refusal(() => mod.aeadOpen(cipher, key, nonce, aad, changed))).toBe('invalid')
        expect(refusal(() => mod.aeadOpen(cipher, key, nonce.subarray(1), aad, changed))).toBe(
          'length'
        )
      }
      for (const v of sym.argon2id)
        expect(
          hex(
            mod.argon2id(unhex(v.password), unhex(v.salt), v.memory_kib, v.passes, v.lanes, v.len)
          )
        ).toBe(v.okm)
      for (const v of sym.role_seed) expect(hex(mod.roleSeed(unhex(v.seed), v.label))).toBe(v.out)
      const parts = new mod.Sha256()
      parts.update(unhex('6162'))
      parts.update(unhex('63'))
      expect(hex(parts.finish())).toBe(hex(mod.digest(about.hashes.sha256, unhex('616263'))))
      const [a, b] = [mod.randomBytes(32), mod.randomBytes(32)]
      expect([a.length, b.length]).toEqual([32, 32])
      expect(hex(a)).not.toBe(hex(b))
    })
  })

describe('the crypto roles are their own module', () => {
  afterEach(async () => {
    unload()
    await ready(cryptoWasm)
  })

  test('the module the app starts with carries none of them', async () => {
    const shared = Object.keys(await wasmBuild())
    const crypto = Object.keys(await cryptoWasm()).filter(
      name => !/^(default|initSync)$/.test(name)
    )
    expect(crypto).toContain('Signer')
    expect(shared.filter(name => crypto.includes(name))).toEqual([])
  })

  test('it loads once, and a role asked for before that says so', async () => {
    unload()
    expect(loaded()).toBe(false)
    expect(() => roles()).toThrow(NO_CRYPTO)
    let calls = 0
    const load = async () => {
      calls++
      return cryptoWasm()
    }
    await Promise.all([ready(load), ready(load)])
    await ready(load)
    expect(calls).toBe(1)
    expect(loaded()).toBe(true)
    expect(JSON.parse(roles().describe()).default).toBe(H1)
  })

  test('a failed load is tried again', async () => {
    unload()
    const failed = await ready(() => Promise.reject(new Error('offline'))).then(
      () => null,
      (e: unknown) => e
    )
    expect(failed instanceof Error).toBe(true)
    expect(loaded()).toBe(false)
    await ready(cryptoJs)
    expect(loaded()).toBe(true)
  })
})
