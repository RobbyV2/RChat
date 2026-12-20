import { expect, test } from 'bun:test'
import { RULES_VERSION } from '../p2p/acl/rules'
import {
  recsDigest,
  signCheckpoint,
  type CheckpointBody,
  type Transfer,
} from '../p2p/acl/checkpoint'
import { IMPL } from '../p2p/acl_room'
import { b64u } from '../p2p/canonical'
import { claimedId2, validate2, type WireV2 } from '../p2p/event_v2'
import { newKeyPair } from '../p2p/keys'
import { LocalHost } from '../p2p/resolve_host'
import { rivalKey } from './p2p_net'
import { ServerWorld } from './p2p_server_world'

// A rules-6 room with control events, messages and seals, and some of them spoiled.
const batch = () => {
  const w = ServerWorld.create('O', { rules: RULES_VERSION })
  const ch = w.channel('O')
  w.join('O', 'M')
  for (let i = 0; i < 120; i++) w.ok(i % 2 ? 'O' : 'M', 'msg', { body: `m${i}`, ch })
  for (let i = 0; i < 50; i++) w.ok(i % 2 ? 'O' : 'M', 'mark')
  const wires = [...w.wires.entries()].filter(([id]) => id !== w.srv).map(([, x]) => x)
  const flip = (s: string) => s.slice(0, -2) + (s.at(-2) === 'A' ? 'B' : 'A') + s.at(-1)
  const spoiled: WireV2[] = []
  for (const x of wires.slice(0, 6)) spoiled.push({ ...x, sig: flip(x.sig) })
  for (const x of wires.filter(x => x.isig).slice(0, 6)) spoiled.push({ ...x, isig: flip(x.isig!) })
  const rival = rivalKey(w.who('M').ik, newKeyPair())
  for (const x of wires.filter(x => x.isig && x.ev.a === w.who('M').a).slice(0, 3))
    spoiled.push({ ...x, ikh: b64u(rival.key) })
  spoiled.push({ ev: wires[0].ev, c: { other: 1 }, sig: wires[0].sig } as unknown as WireV2)
  return { w, raws: [...wires, ...spoiled, 'not an event', null] as unknown[] }
}

test('the room checks a batch in order, with the same verdicts as checking each event', async () => {
  const { w, raws } = batch()
  const host = new LocalHost()
  expect(await host.check(w.srv, raws)).toBeNull()
  await host.load(w.srv, w.acl, w.contents)
  const one = raws.map(raw => validate2(raw, w.srv, RULES_VERSION))
  expect(one.filter(v => v.ok).length).toBeGreaterThan(60)
  expect(one.filter(v => !v.ok).length).toBeGreaterThan(15)
  const checked = await host.check(w.srv, raws)
  expect(checked?.map(v => (v.ok ? v.id : false))).toEqual(one.map(v => (v.ok ? v.id : false)))
  host.drop(w.srv)
  expect(await host.check(w.srv, raws)).toBeNull()
})

test('the room verifies a checkpoint and detects a spoiled signature even if its owner vouched for it', async () => {
  const { w } = batch()
  const host = new LocalHost()
  await host.load(w.srv, w.acl, w.contents)
  const O = w.who('O')
  const { form, sum } = (await host.checkpoint(
    w.srv,
    Object.fromEntries([...w.wires].map(([id, x]) => [id, x.sig]))
  ))!
  const body: CheckpointBody = {
    v: 2,
    srv: w.srv,
    frontier: form.frontier,
    count: form.count,
    recs: form.digests.recs,
    front: form.digests.front,
    hdrs: form.digests.hdrs,
    sum,
    impl: IMPL,
    signer: O.a,
    dev: O.dev,
  }
  const cp = signCheckpoint(body, O, RULES_VERSION)
  const t: Transfer<WireV2> = {
    cp,
    events: form.order.map(id => w.wires.get(id)!),
    ids: form.ids,
    recs: form.recs,
    packed: form.packed,
    front: form.front,
  }
  const verify = async (transfer: Transfer<WireV2>) => {
    host.drop(w.srv)
    expect((await host.adopt(w.srv, transfer)).why).toBeNull()
    for (let i = 0; i <= transfer.events.length; i++) {
      const { done } = await host.verifyStep(w.srv, w.now, 7)
      if (done) return done.state
    }
    throw new Error('Checkpoint verification did not finish')
  }
  expect(await verify(t)).toBe('verified')
  const k = t.events.length - 1
  const events = t.events.map((e, i) =>
    i === k ? { ...e, sig: e.sig.replace(/^./, c => (c === 'A' ? 'B' : 'A')) } : e
  )
  const sigs = new Map(events.map(e => [claimedId2(e), e.sig]))
  const lied = {
    ...body,
    recs: recsDigest(
      t.ids,
      t.ids.map(id => sigs.get(id)!),
      t.recs,
      t.packed
    ),
  }
  const bad = { ...t, events, cp: signCheckpoint(lied, O, RULES_VERSION) }
  const state = await verify(bad)
  expect(typeof state === 'object' && 'mismatch' in state).toBe(true)
})
