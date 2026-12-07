import { beforeAll, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { ready } from '../crypto/load'
import {
  Checked,
  Joined,
  Offer,
  Paired,
  frameKind,
  isRefused,
  normalizeCode,
  parseQr,
  qrText,
  showCode,
  type Refused,
} from '../move/protocol'
import { cryptoWasm } from './helpers/crypto'

interface Case {
  scanned: boolean
  hello: string
  fingerprint: string
  reply: string
  reveal: string
  transcript: string
  digits: string
  confirm_new: string
  confirm_old: string
  link_new: string
  link_old: string
  sealed_new: string
  sealed_old_last: string
  tag_ana: string
  redeem_key_ana: string
  redeem_message: string
  secret_files: string
}
interface Vectors {
  origin: string
  slot: string
  offer_seed: string
  new_nonce: string
  encapsulation: string
  old_nonce: string
  link_new_nonce: string
  link_old_nonce: string
  account: string
  grant: string
  cases: Case[]
}

const v = JSON.parse(
  readFileSync(
    fileURLToPath(
      new URL('../../../../../crates/crypto/tests/vectors/pairing.json', import.meta.url)
    ),
    'utf8'
  )
) as Vectors

const unhex = (text: string) =>
  Uint8Array.from(text.match(/../g) ?? [], byte => Number.parseInt(byte, 16))
const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
const b64u = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64url')

function ok<T>(x: T | Refused): T {
  if (isRefused(x)) throw new Error(x.refused)
  return x
}

const ORIGIN = 'https://chat.example.com'
const SLOT = 'Q2hhdFNsb3RGb3JUZXN0cw'

const pair = (scanned: boolean): [Checked, Checked] => {
  const offer = ok(Offer.create())
  const join = ok(Joined.start(offer.hello(), scanned ? offer.fingerprint() : null))
  const n = ok(offer.answer(ORIGIN, SLOT, join.reply()))
  const o = ok(join.reveal(ORIGIN, SLOT, n.reveal() ?? new Uint8Array()))
  return [n, o]
}

const paired = (): [Paired, Paired] => {
  const [n, o] = pair(true)
  const cn = n.confirm()
  const co = o.confirm()
  return [ok(cn.paired(co.frame)), ok(co.paired(cn.frame))]
}

beforeAll(() => ready(cryptoWasm))

describe('the pairing through the browser build', () => {
  test('gives the bytes the Rust crate pins', () => {
    for (const c of v.cases) {
      const offer = Offer.fromParts(unhex(v.offer_seed), unhex(v.new_nonce))
      expect(hex(offer.hello())).toBe(c.hello)
      expect(hex(offer.fingerprint())).toBe(c.fingerprint)
      const join = Joined.withParts(
        offer.hello(),
        c.scanned ? offer.fingerprint() : null,
        unhex(v.encapsulation),
        unhex(v.old_nonce)
      )
      expect(hex(join.reply())).toBe(c.reply)
      const n = ok(offer.answer(v.origin, v.slot, join.reply()))
      expect(hex(n.reveal() ?? new Uint8Array())).toBe(c.reveal)
      const o = ok(join.reveal(v.origin, v.slot, n.reveal() ?? new Uint8Array()))
      expect(o.reveal()).toBeNull()
      expect([n.digits, o.digits]).toEqual([c.digits, c.digits])
      expect(c.digits.length).toBe(c.scanned ? 6 : 8)
      const cn = n.confirm()
      const co = o.confirm()
      expect([hex(cn.frame), hex(co.frame)]).toEqual([c.confirm_new, c.confirm_old])
      const pn = ok(cn.paired(co.frame))
      const po = ok(co.paired(cn.frame))
      expect([pn.role, po.role]).toEqual(['new', 'old'])
      const ln = pn.linkWith(unhex(v.link_new_nonce))
      const lo = po.linkWith(unhex(v.link_old_nonce))
      expect([hex(ln.frame), hex(lo.frame)]).toEqual([c.link_new, c.link_old])
      const a = ok(ln.finish(lo.frame))
      const b = ok(lo.finish(ln.frame))
      const sealed = ok(a.seal(new TextEncoder().encode('first frame')))
      expect(hex(sealed)).toBe(c.sealed_new)
      expect(new TextDecoder().decode(ok(b.open(sealed)))).toBe('first frame')
      expect(hex(ok(b.seal(new TextEncoder().encode('last frame'), true)))).toBe(c.sealed_old_last)
      const binding = po.grantBinding(v.origin, v.account)
      expect(binding.pairing).toBe(b64u(unhex(c.tag_ana)))
      expect(binding.key).toBe(b64u(unhex(c.redeem_key_ana)))
    }
  })

  test('the new device signs the redemption with the key the old device registered', async () => {
    const { verify } = await import('../crypto/sig')
    const { roles } = await import('../crypto/load')
    const [n, o] = paired()
    const binding = o.grantBinding(ORIGIN, 'ana')
    const sig = n.redeem(ORIGIN, 'ana', 'g1')
    const msg = roles().moveRedeemMessage(ORIGIN, 'g1', Buffer.from(binding.pairing, 'base64url'))
    const key = Buffer.from(binding.key, 'base64url')
    expect(verify(key, msg, Buffer.from(sig, 'base64url')).ok).toBe(true)
    const other = roles().moveRedeemMessage(ORIGIN, 'g2', Buffer.from(binding.pairing, 'base64url'))
    expect(verify(key, other, Buffer.from(sig, 'base64url')).ok).toBe(false)
  })

  test('a scanned code from another device is refused before any digits', () => {
    const offer = ok(Offer.create())
    const other = ok(Offer.create())
    expect(Joined.start(offer.hello(), other.fingerprint())).toEqual({ refused: 'invalid' })
  })

  test('a reveal that was not committed is refused', () => {
    const offer = ok(Offer.create())
    const join = ok(Joined.start(offer.hello(), null))
    const n = ok(offer.answer(ORIGIN, SLOT, join.reply()))
    const reveal = n.reveal() ?? new Uint8Array()
    reveal[3] ^= 1
    expect(join.reveal(ORIGIN, SLOT, reveal)).toEqual({ refused: 'invalid' })
  })

  test('a side cannot pair with its own confirmation, nor with one from another pairing', () => {
    const [n] = pair(false)
    const mine = n.confirm()
    expect(mine.paired(mine.frame)).toEqual({ refused: 'invalid' })
    const [n2, o2] = pair(false)
    const [, o3] = pair(false)
    expect(o3.confirm().paired(n2.confirm().frame)).toEqual({ refused: 'invalid' })
    expect(isRefused(o2.confirm().paired(n2.confirm().frame))).toBe(false)
  })

  test('the digits differ when the slot or site differ', () => {
    const offer = ok(Offer.create())
    const join = ok(Joined.start(offer.hello(), null))
    const n = ok(offer.answer(ORIGIN, SLOT, join.reply()))
    const o = ok(join.reveal(ORIGIN, 'Q2hhdFNsb3RGb3JUZXN0cX', n.reveal() ?? new Uint8Array()))
    expect(o.digits).not.toBe(n.digits)
  })

  test('frames open in order, once, in one direction, and a reload keeps the pair', () => {
    const [n, o] = paired()
    const restored = ok(Paired.restore(n.export()))
    const ln = ok(restored.link())
    const lo = ok(o.link())
    const a = ok(ln.finish(lo.frame))
    const b = ok(lo.finish(ln.frame))
    const one = ok(a.seal(new Uint8Array([1])))
    const two = ok(a.seal(new Uint8Array([2])))
    expect(b.open(two)).toEqual({ refused: 'invalid' })
    expect(Array.from(ok(b.open(one)))).toEqual([1])
    expect(b.open(one)).toEqual({ refused: 'invalid' })
    const back = ok(b.seal(new Uint8Array([3]), true))
    expect(b.open(back)).toEqual({ refused: 'invalid' })
    expect(Array.from(ok(a.open(back)))).toEqual([3])
    expect(a.ended()).toBe(true)
    expect(b.seal(new Uint8Array([4]))).toEqual({ refused: 'unsupported' })
    expect(String(n.export())).toBe('[secret]')
  })

  test('the pair keys agree and are secrets', () => {
    const [n, o] = paired()
    expect(n.secretFor('files').same(o.secretFor('files'))).toBe(true)
    expect(n.secretFor('files').same(o.secretFor('dump'))).toBe(false)
  })
})

describe('frames, codes and scanned text', () => {
  test('a frame of a kind this build does not know is ignored', () => {
    expect(frameKind(new Uint8Array([1, 1]))).toBe('hello')
    expect(frameKind(new Uint8Array([6]))).toBe('sealed')
    expect(frameKind(new Uint8Array([42, 0]))).toBeNull()
    expect(frameKind(new Uint8Array())).toBeNull()
  })

  test('a typed code reads loosely and shows in two halves', () => {
    expect(normalizeCode('k7qm-2xrd')).toBe('K7QM2XRD')
    expect(normalizeCode(' K7QM 2XRD ')).toBe('K7QM2XRD')
    expect(normalizeCode('o1il-0000')).toBe('01110000')
    expect(normalizeCode('K7QM-2XR')).toBeNull()
    expect(normalizeCode('K7QM-2XRU')).toBeNull()
    expect(showCode('K7QM2XRD')).toBe('K7QM-2XRD')
  })

  test('scanned text round-trips with a port in the site and refuses anything else', () => {
    const fp = new Uint8Array(16).fill(7)
    const text = qrText('https://chat.example.com:8443', SLOT, fp)
    expect(parseQr(text)).toEqual({
      origin: 'https://chat.example.com:8443',
      slot: SLOT,
      fingerprint: fp,
    })
    expect(parseQr(text.replace('rchat-move:1:', 'rchat-move:2:'))).toBeNull()
    expect(parseQr(`rchat-move:1:javascript:alert(1):${SLOT}:${b64u(fp)}`)).toBeNull()
    expect(parseQr(`rchat-move:1:https://a.example/path:${SLOT}:${b64u(fp)}`)).toBeNull()
    expect(parseQr('https://chat.example.com')).toBeNull()
  })
})
