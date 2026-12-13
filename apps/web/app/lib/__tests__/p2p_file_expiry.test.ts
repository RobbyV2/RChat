import { madeHere } from '../photo_details'
import { afterEach, describe, expect, test } from 'bun:test'
import { AclWorld, devOwner } from './p2p_acl_world'
import { AGREED } from '../p2p/limits'
import { KICK, SERVER, type AclContent } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { emptySummary } from '../p2p/acl/summary'
import {
  FILE_KEEP_TEXT,
  SWEEP_MS,
  fileKeepContent,
  fileKeepOk,
  filesExpired,
  parseFileKeep,
} from '../p2p/file_expiry'
import { actParts, effectHolds } from '../p2p/flows'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { RESIGN_ACL } from '../p2p/server/types'
import { sharedRules } from '../perms'
import { CUSTOM_MAX, CUSTOM_MIN } from '../upload_expiry'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import { Hub, ManualClock } from './p2p_net'
import { bodies, general, joinWithCode, makeMember, pump, stopAll } from './p2p_server_net'

afterEach(stopAll)

const HOUR = 3600
const DAY = 24 * HOUR

const world = () => {
  const w = new AclWorld({ model: false, agreed: AGREED })
  w.genesis('O1', ['O'])
  w.channel('O1')
  return w
}
const role = (w: AclWorld, pos: number, bits: number) => w.ok('O1', 'role_create', { pos, bits }).id
const join = (w: AclWorld, dev: string) => {
  w.ok('O1', 'add', { to: devOwner(dev) })
  return w.ok(dev, 'join')
}
const keep = (w: AclWorld) => parseFileKeep(w.state().facts.files ?? null)

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the time a room keeps files', () => {
  test('a stored time reads as the shared file expiry choice does', async () => {
    for (const build of [wasmBuild, jsBuild]) {
      await loadPerms(build)
      for (const secs of [CUSTOM_MIN, 2 * DAY, CUSTOM_MAX]) {
        expect(parseFileKeep({ keep: secs })).toBe(secs)
        expect(sharedRules().content_upload_lifetime(secs, 0)).toBe(secs)
      }
      expect(sharedRules().content_upload_lifetime(parseFileKeep({ keep: 0 }), 0)).toBeUndefined()
    }
  })

  test('anything but a whole time from 1 hour to 365 days keeps files until removed', () => {
    for (const raw of [
      null,
      undefined,
      {},
      { keep: 0 },
      { keep: CUSTOM_MIN - 1 },
      { keep: CUSTOM_MAX + 1 },
      { keep: 7200.5 },
      { keep: '7200' },
      'x',
    ])
      expect([raw, parseFileKeep(raw)]).toEqual([raw, 0])
    expect(fileKeepOk(0)).toBe(true)
    expect(fileKeepOk(CUSTOM_MIN)).toBe(true)
    expect(fileKeepOk(CUSTOM_MAX)).toBe(true)
    expect(fileKeepOk(CUSTOM_MIN - 1)).toBe(false)
    expect(fileKeepOk(CUSTOM_MAX + 1)).toBe(false)
    expect(fileKeepOk(HOUR + 0.5)).toBe(false)
  })

  test('a file is past its time from the moment the time ends', () => {
    expect(filesExpired(0, 0, Number.MAX_SAFE_INTEGER)).toBe(false)
    expect(filesExpired(HOUR, 1000, 1000 + HOUR * 1000 - 1)).toBe(false)
    expect(filesExpired(HOUR, 1000, 1000 + HOUR * 1000)).toBe(true)
  })

  test('a write keeps the fields it does not change', () => {
    expect(fileKeepContent({ keep: DAY, later: 1 }, HOUR)).toEqual({ keep: HOUR, later: 1 })
    expect(fileKeepContent(null, 0)).toEqual({ keep: 0 })
  })
})

describe('files: a room keeps its file time in a register', () => {
  test('admitted by the generic rule; only owners and Manage server holders change it', async () => {
    await loadPerms()
    const w = world()
    const MGR = role(w, 5, SERVER)
    const MOD = role(w, 4, KICK)
    for (const d of ['A1', 'B1']) join(w, d)
    w.ok('O1', 'assign', { to: 'A', role: MGR })
    w.ok('O1', 'assign', { to: 'B', role: MOD })
    expect(keep(w)).toBe(0)
    w.ok('O1', 'files', { keep: DAY })
    expect(keep(w)).toBe(DAY)
    w.ok('A1', 'files', { keep: 2 * HOUR })
    expect(keep(w)).toBe(2 * HOUR)
    expect(w.act('B1', 'files', { keep: DAY }).v.s).toBe('A')
    expect(keep(w)).toBe(2 * HOUR)
    expect(w.act('A1', 'files', { keep: 'soon', more: 1 }).v.s).toBe('A')
    expect(keep(w)).toBe(0)
    expect(w.state().facts.files as unknown).toEqual({ keep: 'soon', more: 1 })
  })

  test('a writer demoted concurrently with its write does not count', async () => {
    await loadPerms()
    const w = world()
    const MGR = role(w, 5, SERVER)
    join(w, 'B1')
    w.ok('O1', 'assign', { to: 'B', role: MGR })
    const before = w.heads()
    w.ok('O1', 'revoke', { to: 'B', role: MGR })
    const late = w.ok('B1', 'files', { keep: HOUR }, { ap: before })
    expect(w.state().cut.has(late.id)).toBe(false)
    expect(keep(w)).toBe(0)
  })

  test('it is signed again after a lost device, named in the list of changes, and carried', () => {
    expect(RESIGN_ACL).toContain('files')
    const c = { keep: DAY }
    const s = { ...emptySummary(), files: c as unknown as AclContent }
    expect(effectHolds('files', c, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('files', { keep: 0 }, 'x', 'me', s, 0)).toBe(false)
    expect(actParts('files')).toEqual({ act: 'Change how long files are kept' })
    const entry = CARRY_REGISTERS.find(r => r.type === 'files')!
    const carried = { files: { keep: DAY, extra: 2 } } as unknown as Carried
    expect(entry.keys(carried)).toEqual([''])
    expect(entry.content(carried, '', {})).toEqual({ keep: DAY, extra: 2 })
    expect(entry.keys({} as unknown as Carried)).toEqual([])
    const steps = CARRY_REGISTERS.flatMap(r => r.keys(carried).map(k => r.step(k)))
    expect(steps).toEqual(['fk'])
  })
})

const fileOf = async (fill: number, size = 3000, name = 'notes.bin') => {
  const { hashBytes } = await import('../p2p/hashing')
  const data = new Uint8Array(size).fill(fill)
  const h = await hashBytes(data)
  return {
    data,
    hashed: h,
    att: { h: h.h, size: h.size, blocks: h.blocks.length, name, mime: 'application/octet-stream' },
  }
}

describe('files past their time between devices', () => {
  test('only a manager sets the time; files go everywhere, the sender included, and nobody is struck', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Club')
    const ch = general(a, room)
    await joinWithCode(clock, a, room, b)
    expect(await refusal(b.servers.emitter.setFileKeep(room, HOUR))).not.toBeNull()
    expect(await refusal(a.servers.emitter.setFileKeep(room, 60))).toBe(FILE_KEEP_TEXT)
    expect(a.servers.views.view(room)?.fileKeep).toBe(0)

    const f = await fileOf(3)
    await a.dms.blobs.putOwn(madeHere(new Blob([f.data as BlobPart])), f.hashed, room)
    await a.servers.messages.send(room, { ch, body: 'report', att: [f.att] })
    await pump(clock, async () => (await bodies(b, room, ch)).includes('report'), 'Bob has it')
    await b.dms.blobs.download(f.att)
    await pump(clock, async () => !!(await b.dms.blobs.record(f.att.h))?.done, 'Bob downloaded')
    const row = async (m: typeof a) =>
      (await m.servers.loadChannel(room, ch)).messages.find(x => x.body === 'report')!
    expect((await row(a)).filesExpired).toBeUndefined()

    await a.servers.emitter.setFileKeep(room, 2 * HOUR)
    await pump(clock, () => b.servers.views.view(room)?.fileKeep === 2 * HOUR, 'Bob reads the time')
    // Inside the time nothing goes.
    expect(await a.servers.serve.sweepFiles()).toBe(0)
    expect(await a.servers.serve.entitled(b.node.ik, f.att.h)).toBe(true)

    // Shortened: the file is past the time on the next look, an hour after the last one at most.
    await a.servers.emitter.setFileKeep(room, HOUR)
    await pump(
      clock,
      () => b.servers.views.view(room)?.fileKeep === HOUR,
      'Bob reads the shorter time'
    )
    await clock.advance(SWEEP_MS + 60_000)
    await pump(
      clock,
      async () => !(await a.dms.blobs.record(f.att.h)) && !(await b.dms.blobs.record(f.att.h)),
      'both copies are gone'
    )
    expect((await row(a)).filesExpired).toBe(true)
    expect((await row(b)).filesExpired).toBe(true)
    expect((await row(a)).att.map(x => x.h)).toEqual([f.att.h])

    // Asking for it is answered as missing, whoever still asks, at no cost.
    expect(await a.servers.serve.entitled(b.node.ik, f.att.h)).toBe(false)
    const gate = (m: typeof a) =>
      (
        m.dms.blobs as unknown as {
          deps: { expired: (ik: string, h: string) => Promise<boolean> }
        }
      ).deps.expired
    expect(await gate(a)(b.node.ik, f.att.h)).toBe(true)
    expect(await gate(a)(b.node.ik, (await fileOf(9)).att.h)).toBe(false)
    await b.dms.blobs.download(f.att)
    await pump(
      clock,
      () => b.dms.blobs.view(f.att.h, f.att.size).state !== 'downloading',
      'the ask settled',
      5000,
      15_000
    ).catch(() => {})
    expect((await b.dms.blobs.record(f.att.h))?.done ?? false).toBe(false)
    for (const m of [a, b]) {
      for (const l of [...m.dms.blobs.pipes, ...m.dms.blobs.incoming]) expect(l.strikes).toBe(0)
      for (const l of m.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)
    }

    // Lengthened: the message is inside the time again, and the removed file stays removed.
    await a.servers.emitter.setFileKeep(room, 30 * DAY)
    await pump(
      clock,
      () => b.servers.views.view(room)?.fileKeep === 30 * DAY,
      'Bob reads the longer time'
    )
    expect((await row(b)).filesExpired).toBeUndefined()
    expect(await a.dms.blobs.record(f.att.h)).toBeUndefined()

    // Back to never.
    await a.servers.emitter.setFileKeep(room, 0)
    expect(a.servers.views.view(room)?.fileKeep).toBe(0)
  }, 180_000)

  test('a file that another conversation carries stays', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const kept = await a.servers.create('Kept')
    const timed = await a.servers.create('Timed')
    const f = await fileOf(5)
    await a.dms.blobs.putOwn(madeHere(new Blob([f.data as BlobPart])), f.hashed, kept)
    await a.servers.messages.send(kept, { ch: general(a, kept), body: 'here', att: [f.att] })
    await a.servers.messages.send(timed, { ch: general(a, timed), body: 'there', att: [f.att] })
    const only = await fileOf(6)
    await a.dms.blobs.putOwn(madeHere(new Blob([only.data as BlobPart])), only.hashed, timed)
    await a.servers.messages.send(timed, { ch: general(a, timed), body: 'alone', att: [only.att] })
    await a.servers.emitter.setFileKeep(timed, HOUR)
    clock.t += 2 * HOUR * 1000
    expect(await a.servers.serve.sweepFiles()).toBe(1)
    expect((await a.dms.blobs.record(f.att.h))?.done).toBe(true)
    expect(await a.dms.blobs.record(only.att.h)).toBeUndefined()
  }, 60_000)
})
