import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hybrid } from './fixtures/hybrid_keys'
import {
  agreedTimer,
  dmTimersValue,
  expiryOf,
  leftText,
  messageExpiry,
  parseDmTimers,
  timerFor,
  withTimer,
} from '../disappearing'
import { b64u, hex, unb64u, unhex } from '../e2ee/bytes'
import { encodeRChatGroup } from './helpers/certs'
import { messageInner } from '../e2ee/content'
import { deleteAt, SLACK_SECS, TIMERS } from '../e2ee/ephemeral'
import { engine, type EngineDeps } from '../e2ee/engine'
import type { AadFields } from '../e2ee/envelope'
import { localKeys, openStore, wipe } from '../e2ee/storage'
import { readExports, readWindows } from './helpers/e2ee_layout'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { advance, firstRatchets, keyOf, windowNow } from '../e2ee/windows'
import { expiryMsOf } from '../p2p/dm'
import { built } from './helpers/perms'

const vector = JSON.parse(
  readFileSync(
    join(
      fileURLToPath(new URL('.', import.meta.url)),
      '../../../../../crates/e2ee/tests/vectors/v16.json'
    ),
    'utf8'
  )
) as {
  in: { ephemeral_root: string; start: number; windows: number }
  out: { timers: { timer: number; windows: { key: string }[] }[] }
}

const root = () => unhex(vector.in.ephemeral_root)!

describe('window keys', () => {
  test('the first keys and their steps are the V16 keys', () => {
    const start = vector.in.start
    const ratchets = firstRatchets('ab'.repeat(16), 3, root(), start, start)
    expect(ratchets.map(r => r.timer)).toEqual([...TIMERS])
    for (const r of ratchets) {
      const want = vector.out.timers.find(t => t.timer === r.timer)!.windows.map(w => w.key)
      const got = Array.from({ length: vector.in.windows }, (_, w) => hex(keyOf(r, w)!))
      expect(got).toEqual(want)
      expect(r.start).toBe(start)
    }
  })

  test('a key is gone after its deletion time, and the next one stays', () => {
    const start = 10_000
    const [r] = firstRatchets('ab'.repeat(16), 0, root(), start, start)
    const first = r.key.slice()
    expect(advance(r, start + 2 * 300 + SLACK_SECS - 1)).toBe(r)
    const next = advance(r, deleteAt(start, 300, 0, start))!
    expect(next.window).toBe(1)
    expect(keyOf(next, 0)).toBeNull()
    expect(r.key.every(b => b === 0)).toBe(true)
    expect(hex(next.key)).not.toBe(hex(first))
    expect(hex(keyOf(next, 1)!)).toBe(vector.out.timers[0].windows[1].key)
  })

  test('an ended epoch drops its keys once no window can hold a message', () => {
    const start = 10_000
    const [r] = firstRatchets('ab'.repeat(16), 0, root(), start, start)
    const ended = { ...r, end: start + 100 }
    expect(keyOf(ended, 1)).not.toBeNull()
    expect(keyOf(ended, 2)).toBeNull()
    expect(advance(ended, start + 10_000)).toBeNull()
  })

  test('skewed_clock_keeps_deletions_bounded', () => {
    const merged = 1_700_000_000
    const server = merged + 3 * 3_600
    for (const timer of [300, 3_600]) {
      let r = firstRatchets('ab'.repeat(16), 0, root(), server, merged).find(
        x => x.timer === timer
      )!
      expect(r.start).toBe(merged + SLACK_SECS)
      const firstHeld = new Map<number, number>([[0, merged]])
      for (let now = merged; now < merged + 6 * timer; now += 10) {
        const window = r.window
        const next = advance(r, now)!
        if (next.window !== window) {
          for (let w = window; w < next.window; w++)
            expect(now - (firstHeld.get(w) ?? now)).toBeLessThanOrEqual(2 * timer + SLACK_SECS)
          firstHeld.set(next.window, now)
        }
        r = next
        expect(windowNow(r, now)).toBeGreaterThanOrEqual(0)
      }
      expect(r.window).toBeGreaterThan(1)
    }
  })
})

describe('when copies go', () => {
  test('copies go at the earlier of the send time and the arrival, plus the timer', () => {
    expect(expiryOf(1_000, 300, 1_010)).toBe(1_300)
    expect(expiryOf(5_000, 300, 1_010)).toBe(1_310)
    expect(messageExpiry({ created_at: 1_000, expires_at: 1_300 }, 1_005)).toEqual({
      at: 1_300,
      mismatch: false,
    })
    expect(messageExpiry({ created_at: 1_000, expires_at: null }, 1_005)).toBeNull()
  })

  test('a timer mismatch keeps the shortest timer and says so', () => {
    expect(agreedTimer([3_600, 300, 3_600])).toEqual({ timer: 300, mismatch: true })
    expect(agreedTimer([0, 300])).toEqual({ timer: 300, mismatch: true })
    expect(agreedTimer([300, 300])).toEqual({ timer: 300, mismatch: false })
    expect(
      messageExpiry({ created_at: 1_000, expires_at: 4_600, e2ee: { timer: 3_600 } }, 1_000, 300)
    ).toEqual({ at: 1_300, mismatch: true })
  })

  test('the time left reads short', () => {
    expect(leftText(6 * 3_600 - 10)).toBe('Disappears in 6 h')
    expect(leftText(90)).toBe('Disappears in 2 min')
    expect(leftText(3 * 86_400)).toBe('Disappears in 3 d')
  })

  test('a P2P DM message goes by its own clock or its arrival, whichever is earlier', () => {
    const rec = (exp: unknown, ts: number, receivedAt: number) => ({
      type: 'msg' as const,
      wire: { ev: { ts }, c: { body: 'x', exp } } as never,
      receivedAt,
    })
    expect(expiryMsOf(rec(300, 1_000_000, 1_000_500))).toBe(1_300_000)
    expect(expiryMsOf(rec(300, 9_000_000, 1_000_500))).toBe(1_300_500)
    expect(expiryMsOf(rec(301, 1_000_000, 1_000_500))).toBeNull()
    expect(expiryMsOf(rec('300', 1_000_000, 1_000_500))).toBeNull()
  })
})

describe("each DM's timer on this device", () => {
  test('is parsed defensively', () => {
    expect(parseDmTimers(null)).toEqual({})
    expect(parseDmTimers('{bad')).toEqual({})
    expect(parseDmTimers(JSON.stringify({ v: 2, dms: { 'd:1': 300 } }))).toEqual({})
    expect(
      parseDmTimers(JSON.stringify({ v: 1, dms: { 'd:1': 300, 'd:2': 7, 'p:x': '300' } }))
    ).toEqual({ 'd:1': 300 })
  })

  test('is set, read and taken out', () => {
    const t = withTimer({}, 'd:1', 3_600)
    expect(timerFor(t, 'd:1')).toBe(3_600)
    expect(timerFor(t, 'd:2')).toBe(0)
    expect(withTimer(t, 'd:1', 0)).toEqual({})
    expect(parseDmTimers(dmTimersValue(t))).toEqual(t)
  })
})

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}

describe('the engine seals disappearing content', () => {
  test('under window keys it never keeps the root of, until they are deleted', async () => {
    let now = 100_000
    const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe, now: () => now }
    const e = engine(deps)
    const scope = 'disappearing_1'
    await e.start(scope, true)
    const info = await e.newDevice('alice', false)
    const gid = 'cd'.repeat(16)
    await e.create(
      gid,
      hex(
        encodeRChatGroup({
          instance: 'chat.example.com',
          audience: 1,
          spaceId: 'ab'.repeat(16),
          generation: 1,
          compliance: false,
          public: false,
          complianceKey: '',
        })
      ),
      b64u(hybrid.getPublicKey(new Uint8Array(32).fill(3)))
    )
    expect(await e.keep(gid, 100, 0)).toBe(0)
    const inner = messageInner({
      username: 'alice',
      device: info.id,
      now,
      text: 'soon gone',
      replyTo: null,
      exp: 300,
    })
    const sealed = (await e.sealContent(gid, 'd:5', inner))!
    expect(sealed).not.toBeNull()
    const f: AadFields = {
      group: gid,
      epoch: 0,
      leaf: 0,
      timer: 300,
      window: 0,
      row: 1,
      scope: 'd:5',
      threadRoot: 0,
      target: 0,
    }
    const signer = { pub: unb64u(info.signaturePub)!, username: 'alice', device: info.id }
    const opened = await e.openContent(f, sealed.env, sealed.frank, signer)
    expect(opened.ok && opened.inner.text).toBe('soon gone')
    const db = await openStore(scope)
    const keys = await localKeys(db)
    expect((await readExports(db, keys.wrap, gid)).map(x => x.ephemeral.length)).toEqual([0])
    expect((await readWindows(db, keys.wrap, gid)).map(r => r.timer)).toEqual([...TIMERS])
    db.close()
    now = (100 + 2 * 300 + SLACK_SECS) * 1000
    expect(await e.openContent(f, sealed.env, sealed.frank, signer)).toEqual({
      ok: false,
      reason: 'missing_epoch',
    })
    expect(await e.sweepWindows()).toBe(1)
    await e.close()
  })
})
