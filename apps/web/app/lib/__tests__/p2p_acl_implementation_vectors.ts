import { expect } from 'bun:test'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { bit, toWire } from '../perms'
import { RULES_TEXT_ONLY, RULES_VERSION } from '../p2p/acl/rules'
import { headerOf, SEAL, type WireV2 } from '../p2p/event_v2'
import { identityTexts } from '../p2p/keys'
import { AGREED, LOCAL } from '../p2p/limits'
import { LocalHost } from '../p2p/resolve_host'
import { MIN, ServerWorld } from './p2p_server_world'

// The reference model has no content layer. Generate real signed envelopes on a supported
// room version, then check the wire and decide it with the same WASM host the app uses.
type Signed = { id: string; wire: WireV2 }

async function withRoom(
  w: ServerWorld,
  run: (host: LocalHost, deliver: (sent: Signed) => Promise<void>) => Promise<void>
) {
  const host = new LocalHost()
  try {
    expect((await host.load(w.srv, w.acl, w.contents)).refused).toEqual([])
    await run(host, async sent => {
      const out = await judge(host, w, sent)
      expect(out.s).toBe(sent.wire.ev.L === 'a' ? 'A' : 'C')
    })
  } finally {
    host.drop(w.srv)
  }
}

export async function boundedModeration() {
  const w = ServerWorld.create('O', { rules: RULES_VERSION })
  const ch = w.channel('O')
  w.join('O', 'A')
  w.join('O', 'M')
  const bits = toWire(bit('PinMessages') | bit('DeleteMessages'), RULES_VERSION)
  const role = w.ok('O', 'role_create', { pos: 5, bits })
  w.ok('O', 'assign', { to: w.who('M').a, role: role.id })
  const ap = w.plan('M', 'pin').ap
  const before = w.ok('A', 'msg', { body: 'before', ch })
  w.ok('O', 'mark')
  const after = w.ok('A', 'msg', { body: 'after', ch })
  w.ok('A', SEAL)
  const ids = [before.id, after.id]
  // Same authority and same position for all four actions. Only the target's position changes.
  await withRoom(w, async (host, deliver) => {
    const pin = w.ok('M', 'pin', { target: before.id, on: true, ch }, { ap })
    await deliver(pin)
    await deliver(w.ok('M', 'pin', { target: after.id, on: true, ch }, { ap }))
    await deliver(w.ok('M', SEAL))
    const shown = () => host.display(w.srv, ids)
    expect((await shown()).map(m => m?.pin)).toEqual([{ id: pin.id, on: true }, null])
    for (const target of ids) await deliver(w.ok('M', 'redact', { target, ch }, { ap }))
    await deliver(w.ok('M', SEAL))
    const live = await shown()
    expect(live[0]?.hidden?.why).toBe('redacted')
    expect(live[1]?.hidden).toBeNull()
    expect((await host.load(w.srv, w.acl, w.contents)).refused).toEqual([])
    expect(await shown()).toEqual(live)
  })
}

// A proof using a message header is meaningful on rules 4. On rules 6 a proof side also
// needs an identity signature, which ordinary messages do not carry.
export async function boundedProofsAndHolds() {
  const w = ServerWorld.create('O', { rules: RULES_TEXT_ONLY })
  const ch = w.channel('O')
  w.join('O', 'A')
  w.join('O', 'B')
  const seq = w.plan('A', 'msg').seq + 1
  const o = w.who('O')
  const dev = w.who('A').dev
  await withRoom(w, async (host, deliver) => {
    const proofs = (devs?: string[]) => host.proofs(w.srv, o.a, o.dev, identityTexts(o.ik).h, devs)
    const ids: string[] = []
    for (let i = 0; i < 16; i++) {
      const msg = w.ok('A', 'msg', { body: String(i), ch }, { seq })
      await deliver(msg)
      ids.push(msg.id)
    }
    const dropped = (await host.drops(w.srv)).content
    const kept = ids.filter(id => !dropped.includes(id)).sort()
    expect(kept).toHaveLength(2)
    expect((await host.drops(w.srv)).content).toEqual([])
    expect(await proofs()).toEqual([])
    await deliver(w.ok('A', 'mark', {}, { seq: seq + 1 }))
    const candidates = await proofs()
    expect(candidates).toEqual([{ dev, f: seq, x: kept[0], y: kept[1] }])
    expect(await proofs()).toEqual([])
    const [pair] = candidates
    const evidence = { x: headerOf(w.wires.get(pair.x)!), y: headerOf(w.wires.get(pair.y)!) }
    await deliver(w.ok('O', 'proof', evidence))
    expect(await proofs([dev])).toEqual([])
    const repeat = w.build('B', 'proof', evidence)
    expect(await judge(host, w, repeat)).toEqual({ s: 'R', why: 'proof' })
  })

  const future = ServerWorld.create('O', { rules: RULES_VERSION })
  const room = future.channel('O')
  future.join('O', 'A')
  const ts = future.now + LOCAL.acl.holdMs + MIN
  const body = { ch: room, body: 'later' }
  const invalidSeq = future.plan('A', 'msg').seq + AGREED.w4 + 1
  await withRoom(future, async host => {
    const receive = (signed: Signed) => judge(host, future, signed)
    expect(await receive(future.build('A', 'settings', { name: 'Mine' }, { ts }))).toEqual({
      s: 'R',
      why: 'auth',
    })
    expect(await receive(future.build('A', 'msg', body, { ts, seq: invalidSeq }))).toEqual({
      s: 'R',
      why: 'W4',
    })
    const acl = future.build('O', 'mark', {}, { ts })
    const content = future.build('A', 'msg', body, { ts })
    expect(await receive(acl)).toEqual({ s: 'H' })
    expect(await receive(content)).toEqual({ s: 'H' })
    future.now = ts
    expect((await receive(acl)).s).toBe('A')
    expect((await receive(content)).s).toBe('C')
  })
}

async function judge(host: LocalHost, w: ServerWorld, { id, wire }: Signed) {
  const checked = (await host.check(w.srv, [wire]))?.[0]
  if (!checked?.ok) throw new Error('Wire check failed: ' + JSON.stringify(checked))
  expect(checked.id).toBe(id)
  return wire.ev.L === 'a'
    ? (await host.acl(w.srv, id, checked.wire, w.now)).out
    : host.content(w.srv, id, checked.wire, w.now)
}

export async function mixedProofPosition() {
  const w = ServerWorld.create('O', { rules: RULES_TEXT_ONLY })
  const ch = w.channel('O')
  w.join('O', 'A')
  w.join('O', 'B')
  const before = w.plan('A', 'mark').ap
  const x = w.ok('A', 'mark')
  const sibling = w.ok('O', 'mark', {}, { ap: before })
  await withRoom(w, async host => {
    // Both content positions omit x. Only one lies entirely in the proof's past.
    const proof = (ap: string[]) => {
      const y = w.build('A', 'msg', { body: 'later', ch }, { seq: x.wire.ev.seq + 1, ap })
      return w.build('B', 'proof', { x: headerOf(x.wire), y: headerOf(y.wire) }, { ap: [x.id] })
    }
    expect(await judge(host, w, proof([sibling.id]))).toEqual({ s: 'R', why: 'proof' })
    expect((await judge(host, w, proof(before))).s).toBe('A')
  })
}

export async function redactionStability() {
  const w = ServerWorld.create('O', { rules: RULES_VERSION })
  const ch = w.channel('O')
  for (const name of ['A', 'B', 'C', 'D', 'E']) w.join('O', name)
  const stale = w.plan('B', 'mark').ap
  w.ok('O', 'mark')
  const target = w.ok('A', 'msg', { body: 'delete', ch })
  w.ok('A', SEAL)
  const r = w.ok('O', 'redact', { target: target.id, ch })
  w.ok('O', SEAL)
  const ack = { ack: [r.id] }
  await withRoom(w, async (host, deliver) => {
    const stable = async () => (await host.purgeable(w.srv)).causes.find(c => c.id === r.id)?.stable
    const owed = (name: string) => host.acks(w.srv, w.who(name).a)
    expect(await stable()).toBe(false)
    expect(await owed('O')).toEqual([])
    expect(await owed('A')).toEqual([])
    expect(await owed('E')).toEqual([r.id])
    await deliver(w.ok('B', 'mark', ack, { ap: stale }))
    for (const name of ['O', 'A']) await deliver(w.ok(name, 'mark', ack))
    for (const name of ['C', 'D', 'E']) await deliver(w.ok(name, 'mark'))
    expect(await stable()).toBe(false)
    for (const name of ['C', 'D']) await deliver(w.ok(name, 'mark', ack))
    expect(await stable()).toBe(false)
    expect(await owed('C')).toEqual([])
    expect(await owed('E')).toEqual([r.id])
    await deliver(w.ok('E', 'mark', ack))
    expect(await stable()).toBe(true)
  })
}

export function visibilityBudget() {
  // Measure work at a fixed seed. Wall time depends on the machine and concurrent builds.
  const bench = fileURLToPath(new URL('../../../scripts/acl_bench.ts', import.meta.url))
  const run = spawnSync(process.execPath, [bench, 'visibility', '300', '7', '2000', '64'], {
    encoding: 'utf8',
    timeout: 60_000,
  })
  if (run.error) throw run.error
  if (run.status !== 0) throw new Error('Visibility benchmark failed: ' + run.stderr)
  const stats = JSON.parse(run.stdout.trim())
  expect(stats.shape).toBe('visibility')
  expect(stats.cache_mib).toBe(64)
  expect(stats.contents).toBe(2000)
  expect(stats.rendered).toBeGreaterThan(1000)
  expect(stats.positions).toBeGreaterThan(100)
  expect(stats.positions).toBeLessThan(stats.contents)
  expect(stats.admit_subset_evaluations).toBeGreaterThan(0)
  expect(stats.admit_subset_evaluations).toBeLessThanOrEqual(stats.positions)
  expect(stats.cache_kept).toBeGreaterThan(0)
  expect(stats.cache_kept).toBeLessThanOrEqual(stats.positions)
  expect(stats.st_subset_evaluations).toBe(0)
}
