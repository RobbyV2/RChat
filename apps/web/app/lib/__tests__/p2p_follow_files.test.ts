import { madeHere } from '../photo_details'
import { beforeAll, expect, test } from 'bun:test'
import { copyFiles, filesOf } from '../p2p/content'
import { hashBytes } from '../p2p/hashing'
import { loadPerms } from './helpers/perms'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump, restart, stopMember } from './p2p_server_net'

beforeAll(() => loadPerms())

const fileOf = async (fill: number, size: number, name: string, mime: string) => {
  const data = new Uint8Array(size).fill(fill)
  const hashed = await hashBytes(data)
  return {
    data,
    hashed,
    att: { h: hashed.h, size: hashed.size, blocks: hashed.blocks.length, name, mime },
  }
}

test('a delivered copy carries the files of its original and nothing malformed', async () => {
  const { att } = await fileOf(4, 12, 'plan.txt', 'text/plain')
  expect(filesOf('fcopy', { ch: 'x', body: '', att: [att] })).toEqual([att.h])
  expect(filesOf('msg', { ch: 'x', body: '', att: [att] })).toEqual([att.h])
  for (const c of [
    { att: 'plan.txt' },
    { att: [{ ...att, size: -1 }] },
    { att: [att, att] },
    { att: [] },
    null,
    'text',
  ]) {
    expect(filesOf('fcopy', c)).toEqual([])
    expect(copyFiles(c)).toEqual([])
  }
  expect(filesOf('fgone', { att: [att] })).toEqual([])
})

test('a reader of the receiving room downloads a copied file that an outsider cannot get', async () => {
  const clock = new ManualClock(),
    hub = new Hub()
  const a = await makeMember(hub, 'Publisher', clock)
  const b = await makeMember(hub, 'Receiver', clock)
  let reader = await makeMember(hub, 'Reader', clock)
  const outsider = await makeMember(hub, 'Outsider', clock)
  try {
    const src = await a.servers.create('Harbor notes')
    await joinWithCode(clock, a, src, b)
    const sch = a.servers.views.view(src)!.channels[0].id
    const dst = await b.servers.create('Quay')
    await joinWithCode(clock, b, dst, reader)
    const ch = b.servers.views.view(dst)!.channels[0].id
    await a.servers.emitter.setAnnouncement(src, sch, { on: true })
    await pump(
      clock,
      () => b.servers.views.view(src)!.channels[0].announcement === true,
      'receiver knows the announcement channel',
      100
    )
    const id = await b.servers.subscriptions.followChannel(src, sch, dst, ch)
    const f = await fileOf(7, 2 * 1024 * 1024 + 3, 'tides.bin', 'application/octet-stream')
    await a.dms.blobs.putOwn(madeHere(new Blob([f.data as BlobPart])), f.hashed)
    const original = await a.servers.messages.send(src, {
      ch: sch,
      body: 'Tide tables',
      att: [f.att],
    })
    await a.servers.messages.publish(src, original, true)
    const copy = async () =>
      (await reader.servers.loadChannel(dst, ch)).messages.find(m => m.follow?.id === id)
    await pump(clock, async () => (await copy())?.att.length === 1, 'copy delivered', 100)
    expect((await copy())!.att[0].h).toBe(f.att.h)
    expect(reader.servers.views.view(src)).toBe(null)
    await pump(
      clock,
      async () => !!(await b.dms.blobs.record(f.att.h))?.done,
      'the deliverer holds the file',
      100
    )
    expect(await b.servers.serve.entitled(reader.node.ik, f.att.h)).toBe(true)
    await reader.dms.blobs.download(f.att)
    await pump(
      clock,
      async () => !!(await reader.dms.blobs.record(f.att.h))?.done,
      'reader downloaded the copied file',
      100
    )
    await b.node.addContact(await outsider.node.myCard())
    await pump(clock, () => outsider.node.contact(b.node.ik)?.state === 'incoming', 'request')
    await outsider.node.accept(b.node.ik)
    await pump(clock, () => b.node.contact(outsider.node.ik)?.state === 'mutual', 'mutual')
    expect(await b.servers.serve.entitled(outsider.node.ik, f.att.h)).toBe(false)
    expect(await reader.servers.serve.entitled(outsider.node.ik, f.att.h)).toBe(false)
    await outsider.dms.blobs.download(f.att)
    await pump(
      clock,
      () => outsider.dms.blobs.view(f.att.h, f.att.size).state !== 'downloading',
      'outsider refused',
      5000,
      15_000
    ).catch(() => {})
    expect((await outsider.dms.blobs.record(f.att.h))?.done ?? false).toBe(false)
    // The compact content sent to the evaluator on restart must carry the signed copy claim.
    // A reader of the destination has no access to the source to reconstruct it later.
    stopMember(a)
    stopMember(b)
    stopMember(reader)
    reader = await restart(hub, reader, clock)
    await pump(clock, () => reader.servers.myMembership(dst) === 'join', 'destination restored')
    expect((await copy())?.att[0]?.h).toBe(f.att.h)
    expect(await reader.servers.serve.entitled(outsider.node.ik, f.att.h)).toBe(false)
  } finally {
    stopMember(a)
    stopMember(b)
    stopMember(reader)
    stopMember(outsider)
  }
}, 90_000)
