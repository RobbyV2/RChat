import { beforeAll, describe, expect, test } from 'bun:test'
import { ready } from '../crypto/load'
import type { Plan } from '../move/frames'
import { Joined, Offer, isRefused, type Paired, type Refused } from '../move/protocol'
import {
  forgetMove,
  loadMove,
  saveLanded,
  saveManifest,
  savedRole,
  savePair,
  saveProgress,
  saveSeat,
} from '../move/saved'
import type { StorageLike } from '../settings'
import { cryptoWasm } from './helpers/crypto'

function ok<T>(x: T | Refused): T {
  if (isRefused(x)) throw new Error(x.refused)
  return x
}

const pair = (): [Paired, Paired] => {
  const offer = ok(Offer.create())
  const join = ok(Joined.start(offer.hello(), offer.fingerprint()))
  const n = ok(offer.answer('https://a.example', 'slot', join.reply()))
  const o = ok(join.reveal('https://a.example', 'slot', n.reveal() ?? new Uint8Array()))
  const cn = n.confirm()
  const co = o.confirm()
  return [ok(cn.paired(co.frame)), ok(co.paired(cn.frame))]
}

const memory = (): StorageLike & { map: Map<string, string> } => {
  const map = new Map<string, string>()
  return {
    map,
    getItem: k => map.get(k) ?? null,
    setItem: (k, v) => void map.set(k, v),
    removeItem: k => void map.delete(k),
  }
}

const seat = {
  role: 'new' as const,
  origin: 'https://a.example',
  slot: 'slot',
  seat: 'seat-token',
  expires: 2_000,
  limit: null,
}

const plan: Plan = {
  kind: 'plan',
  id: 'm1',
  accounts: [
    { origin: 'https://a.example', username: 'ana', signIn: true, settings: true, identities: [] },
  ],
  done: [],
}

beforeAll(() => ready(cryptoWasm))

describe('a move kept for the tab', () => {
  test('comes back with its seat, pair, plan and what was applied', () => {
    const store = memory()
    const [n, o] = pair()
    saveSeat(store, seat)
    savePair(store, n)
    saveProgress(store, { plan, done: ['account\nhttps://a.example\nana'] })
    expect(savedRole(store, 1_000)).toBe('new')
    expect(savedRole(store, 2_000)).toBeNull()
    const back = loadMove(store, 1_000)
    expect(back?.role).toBe('new')
    expect([back?.slot, back?.seat, back?.limit]).toEqual(['slot', 'seat-token', null])
    expect(back?.progress?.plan.accounts).toEqual(plan.accounts)
    expect(back?.progress?.done).toEqual(['account\nhttps://a.example\nana'])
    const restored = back?.paired as Paired
    expect(restored.grantBinding('https://a.example', 'ana')).toEqual(
      o.grantBinding('https://a.example', 'ana')
    )
  })

  test('is gone once the relay would have ended it, and when forgotten', () => {
    const store = memory()
    saveSeat(store, seat)
    expect(loadMove(store, 2_000)).toBeNull()
    expect(store.map.size).toBe(0)
    saveSeat(store, seat)
    forgetMove(store)
    expect(loadMove(store, 1)).toBeNull()
  })

  test("the old device's offer and limit are kept", () => {
    const store = memory()
    saveSeat(store, { ...seat, role: 'old', limit: 64 })
    saveManifest(store, 'AAAA')
    const back = loadMove(store, 1)
    expect([back?.role, back?.limit, back?.manifest, back?.paired]).toEqual([
      'old',
      64,
      'AAAA',
      null,
    ])
    expect(back?.landed).toEqual({})
    saveLanded(store, { 'a\nana\nmain': 'uuid-1' })
    expect(loadMove(store, 1)?.landed).toEqual({ 'a\nana\nmain': 'uuid-1' })
  })

  test('nothing is written for a pair or progress without a seat, and damaged text reads as none', () => {
    const store = memory()
    const [n] = pair()
    savePair(store, n)
    saveProgress(store, { plan, done: [] })
    expect(store.map.size).toBe(0)
    store.map.set('rchat_move', '{"v":1,"old":"yes"}')
    expect(loadMove(store, 1)).toBeNull()
    store.map.set('rchat_move', 'not json')
    expect(loadMove(store, 1)).toBeNull()
  })
})
