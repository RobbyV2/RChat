import { expect, test } from 'bun:test'
import { b64u, cat, hex, lp, u16, u32, u64, u8, unb64u, unhex, utf8 } from '../e2ee/bytes'
import {
  decodeRChatGroup,
  encodeRChatGroup,
  identityBytes,
  parseIdentity,
  type RChatGroupFields,
} from './helpers/certs'
import { chainOk, noticeHash, parseNotice } from '../e2ee/notices'
import { hybrid } from './fixtures/hybrid_keys'

const ID = '000102030405060708090a0b0c0d0e0f'

test('integers are big-endian and refuse what does not fit', () => {
  expect([...u8(7)]).toEqual([7])
  expect([...u16(0x0102)]).toEqual([1, 2])
  expect([...u32(0x01020304)]).toEqual([1, 2, 3, 4])
  expect([...u64(1_700_000_000_000)]).toEqual([0, 0, 1, 139, 207, 229, 104, 0])
  expect([...u64(2n ** 64n - 1n)]).toEqual(new Array(8).fill(255))
  expect(() => u8(256)).toThrow()
  expect(() => u32(-1)).toThrow()
})

test('a length prefix is two bytes and counts at most 65,535', () => {
  expect([...lp('ab')]).toEqual([0, 2, 97, 98])
  expect(lp(new Uint8Array(65_535)).length).toBe(65_537)
  expect(() => lp(new Uint8Array(65_536))).toThrow()
  expect([...cat(u8(1), new Uint8Array(0), u8(2))]).toEqual([1, 2])
})

test('base64url and hex round trip and refuse other text', () => {
  for (let n = 0; n < 40; n++) {
    const b = Uint8Array.from({ length: n }, (_, i) => (i * 37 + n) & 255)
    expect(unb64u(b64u(b))).toEqual(b)
    expect(unhex(hex(b))).toEqual(b)
  }
  expect(b64u(new Uint8Array([251, 255]))).toBe('-_8')
  expect(unb64u('-_8=')).toBeNull()
  expect(unb64u('+/8')).toBeNull()
  expect(unb64u('A')).toBeNull()
  expect(unb64u('-_9')).toBeNull()
  expect(unhex('00AB')).toBeNull()
  expect(unhex('0')).toBeNull()
})

test('identity parse rejects bad credentials', () => {
  const good = `rchat1|d|alice|${ID}`
  expect(parseIdentity(utf8(good))).toEqual({ kind: 'd', username: 'alice', deviceId: ID })
  expect(new TextDecoder().decode(identityBytes(parseIdentity(utf8(good))!))).toBe(good)
  expect(parseIdentity(utf8(`rchat1|g|-|${ID}`))?.kind).toBe('g')
  expect(parseIdentity(utf8(`rchat1|c|-|${ID}`))?.kind).toBe('c')
  for (const bad of [
    `rchat1|d|Alice|${ID}`,
    `rchat1|x|alice|${ID}`,
    `rchat1|d|alice|${ID.slice(1)}`,
    `rchat1|d|${ID}`,
    `rchat1|g|alice|${ID}`,
    `rchat1|c|alice|${ID}`,
    `rchat1|d|-|${ID}`,
    `rchat2|d|alice|${ID}`,
    `rchat1|d|alice|${ID}|more`,
    `rchat1|d|alice|${ID.toUpperCase()}`,
    `rchat1|d|al ice|${ID}`,
    `rchat1|d||${ID}`,
  ])
    expect(parseIdentity(utf8(bad))).toBeNull()
  expect(parseIdentity(new Uint8Array([0xff, 0xfe]))).toBeNull()
})

const group: RChatGroupFields = {
  instance: 'chat.example',
  audience: 3,
  spaceId: '07'.repeat(16),
  generation: 3,
  compliance: true,
  public: false,
  complianceKey: b64u(hybrid.getPublicKey(new Uint8Array(32).fill(9))),
}

test('the group binding round trips and refuses other versions', () => {
  const bytes = encodeRChatGroup(group)
  expect(decodeRChatGroup(bytes)).toEqual(group)
  const other = bytes.slice()
  other[0] = 2
  expect(decodeRChatGroup(other)).toBeNull()
  expect(decodeRChatGroup(cat(bytes, u8(0)))).toBeNull()
  expect(decodeRChatGroup(bytes.subarray(0, bytes.length - 1))).toBeNull()
  expect(decodeRChatGroup(encodeRChatGroup({ ...group, complianceKey: '' }))).toBeNull()
  const long = { ...group, instance: `${'a'.repeat(70)}.example` }
  expect(decodeRChatGroup(encodeRChatGroup(long))).toEqual(long)
  // A length written in more bytes than it needs.
  expect(decodeRChatGroup(cat(u8(1), u8(0x40), u8(12), bytes.subarray(2)))).toBeNull()
  expect(() => encodeRChatGroup({ ...group, spaceId: 'zz' })).toThrow()
})

const body = (v: number, managers: number, prev: string, extra = '') =>
  utf8(
    `{"v":${v},"kind":"settings","space":"aa","generation":2,"settings":{"public":false,"compliance":false,"history_share":true,"link_previews":false,"webhooks_plain":false,"require_e2ee_calls":true,"disappear_secs":0,"rotate_secs":604800,"pad":"large","managers":[${Array.from(
      { length: managers },
      (_, i) => `"m${i}"`
    ).join(
      ','
    )}]${extra}},"actor":"alice","device":"${ID}","ts":1700000000000,"prev":"${prev}"${extra}}`
  )

test('notice parse ignores unknown fields', () => {
  const plain = parseNotice(body(1, 2, ''))
  expect(plain).toEqual({
    kind: 'settings',
    space: 'aa',
    generation: 2,
    settings: {
      public: false,
      compliance: false,
      historyShare: true,
      linkPreviews: false,
      webhooksPlain: false,
      requireE2eeCalls: true,
      disappearSecs: 0,
      rotateSecs: 604800,
      pad: 'large',
      managers: ['m0', 'm1'],
    },
    actor: 'alice',
    device: ID,
    ts: 1700000000000,
    prev: '',
  })
  expect(parseNotice(body(1, 2, '', ',"later":{"x":1}'))).toEqual(plain)
})

test('notice parse refuses other versions, long manager lists and other shapes', () => {
  expect(parseNotice(body(2, 1, ''))).toBeNull()
  expect(parseNotice(body(1, 50, ''))).not.toBeNull()
  expect(parseNotice(body(1, 51, ''))).toBeNull()
  expect(parseNotice(utf8('{}'))).toBeNull()
  expect(parseNotice(utf8('not json'))).toBeNull()
  expect(parseNotice(utf8('[]'))).toBeNull()
})

test('a notice chain detects a wrong previous hash', () => {
  const first = body(1, 1, '')
  const hash = noticeHash(first)
  expect(hash).toHaveLength(64)
  expect(chainOk('', first)).toBe(true)
  expect(chainOk(hash, body(1, 1, hash))).toBe(true)
  expect(chainOk(hash, first)).toBe(false)
  expect(chainOk('', body(1, 1, hash))).toBe(false)
})
