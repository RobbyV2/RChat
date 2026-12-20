import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { assetPath } from '../../../scripts/p2p_vectors/areas'
import { AclReplica } from '../p2p/acl/admit'
import {
  checkTransfer,
  formOf,
  parseTransfer,
  signCheckpoint,
  sumDigest,
  type CheckpointBody,
  type CpForm,
  type Transfer,
} from '../p2p/acl/checkpoint'
import type { AclEv } from '../p2p/acl/rules'
import { canonicalSummary } from '../p2p/acl/summary'
import { buildSummary } from '../p2p/acl/summary_oracle'
import { IMPL } from '../p2p/acl_room'
import { restoreForm } from '../p2p/acl_room_checkpoint'
import { keyId, publicOf } from '../p2p/keys'
import { MODEL_LIMITS, testBinds } from './p2p_acl_world'
import { stateOf } from './p2p_vectors_acl'

// Checkpoints for assets/p2p/checkpoint.json, over the access traces of assets/p2p/acl.json: what
// the signer's pass makes of each trace once every event is received, a signed transfer, and what
// a joiner's checks make of that transfer when parts of it change.

const sigOf = (id: string) => `s.${id}`
const digest = (s: string) => createHash('sha256').update(s).digest('base64url')

interface Trace {
  name: string
  events: AclEv[]
}

const replicaOf = (events: readonly AclEv[]) => {
  const r = new AclReplica({ binds: testBinds, agreed: MODEL_LIMITS })
  for (const e of events) r.receive(e)
  return r
}

const summaryOf = (r: AclReplica) =>
  buildSummary({
    ix: r.acl.ix,
    unknownRules: r.unknownRules,
    unknownCount: 0,
    gone: new Map(),
    state: () => r.state(),
    evaluation: () => r.acl.evaluation(),
    heads: () => [],
  }).summary

const passOf = (t: Trace) => {
  const r = replicaOf(t.events)
  const form = formOf(r.acl, id => r.rec(id), sigOf)
  return { r, form, sum: sumDigest(canonicalSummary(summaryOf(r))) }
}

// A joiner's replica restored from the form: every admission state it restores, in admission
// order, and the state it evaluates.
const restoredOf = (t: Trace, form: CpForm) => {
  const r = new AclReplica({ binds: testBinds, agreed: MODEL_LIMITS })
  const byId = new Map(t.events.map(e => [e.id, structuredClone(e)]))
  if (
    !restoreForm(
      r,
      form.order.map(id => byId.get(id)!),
      form
    )
  )
    throw new Error(`${t.name}: the form does not restore`)
  return {
    restored: digest(JSON.stringify(form.order.map(id => stateOf(r.rec(id).local)))),
    adopted: digest(JSON.stringify(stateOf(r.state()))),
  }
}

// A change to a transfer: the value at a path set, or removed when `to` is absent.
interface Op {
  at: (string | number)[]
  to?: unknown
}

const apply = (x: unknown, ops: readonly Op[]) => {
  const out = JSON.parse(JSON.stringify(x)) as Record<string | number, unknown>
  for (const op of ops) {
    let o = out
    for (const k of op.at.slice(0, -1)) o = o[k] as Record<string | number, unknown>
    const last = op.at[op.at.length - 1]
    if ('to' in op) o[last] = op.to
    else if (Array.isArray(o)) o.splice(last as number, 1)
    else delete o[last]
  }
  return out
}

const SEED = Uint8Array.from({ length: 32 }, (_, i) => i + 1)

export const checkpointVectors = () => {
  const { traces } = JSON.parse(readFileSync(assetPath('acl'), 'utf8')) as { traces: Trace[] }
  const forms = traces.map(t => {
    const { form, sum } = passOf(t)
    return {
      name: t.name,
      frontier: form.frontier,
      count: form.count,
      digests: form.digests,
      form: digest(JSON.stringify([form.order, form.ids, form.recs, form.packed, form.front])),
      sum,
      ...restoredOf(t, form),
    }
  })

  const base = traces.find(t => t.name === 'seed 4')!
  const { form, sum } = passOf(base)
  const genesis = base.events[0]
  const dk = { sk: SEED, pk: publicOf(SEED) }
  const body: CheckpointBody = {
    v: 2,
    srv: genesis.id,
    frontier: form.frontier,
    count: form.count,
    recs: form.digests.recs,
    front: form.digests.front,
    hdrs: form.digests.hdrs,
    sum,
    impl: IMPL,
    signer: genesis.a,
    dev: keyId(dk.pk),
  }
  const byId = new Map(base.events.map(e => [e.id, e]))
  const transfer: Transfer = {
    cp: signCheckpoint(body, { ik: dk, dk }, genesis.c.rules),
    events: form.order.map(id => byId.get(id)!),
    ids: form.ids,
    recs: form.recs,
    packed: form.packed,
    front: form.front,
  }
  const n = form.count
  const cases: { name: string; ops: Op[] }[] = [
    { name: 'as signed', ops: [] },
    {
      name: 'fields it does not know',
      ops: [
        { at: ['later'], to: 1 },
        { at: ['cp', 'next'], to: 'x' },
      ],
    },
    { name: 'another evaluator version', ops: [{ at: ['cp', 'impl'], to: IMPL + 1 }] },
    { name: 'another server', ops: [{ at: ['cp', 'srv'], to: 'g1' }] },
    { name: 'signed by no owner', ops: [{ at: ['cp', 'signer'], to: 'Z' }] },
    { name: 'a device that is no key', ops: [{ at: ['cp', 'dev'], to: 'O1' }] },
    { name: 'content other than signed', ops: [{ at: ['cp', 'sum'], to: form.digests.front }] },
    {
      name: 'ids out of order',
      ops: [
        { at: ['ids', 0], to: form.ids[1] },
        { at: ['ids', 1], to: form.ids[0] },
      ],
    },
    {
      name: 'an id missing',
      ops: [
        { at: ['ids', n - 1] },
        { at: ['recs', n - 1] },
        { at: ['packed', n - 1] },
        { at: ['events', n - 1] },
      ],
    },
    {
      name: 'a frontier not held',
      ops: [{ at: ['ids', form.ids.indexOf(form.frontier[0])], to: `${form.frontier[0]}\u0001` }],
    },
    { name: 'a position past the end', ops: [{ at: ['packed', 0, 'v'], to: [n] }] },
    { name: 'a cut past the end', ops: [{ at: ['front', 'cut'], to: [[n, '0/']] }] },
    { name: 'another frontier state', ops: [{ at: ['front', 'tail'], to: [0] }] },
    { name: 'a malformed version', ops: [{ at: ['cp', 'v'], to: 3 }] },
    { name: 'a malformed class', ops: [{ at: ['recs', 0, 'cls'], to: 'Q' }] },
    { name: 'a malformed rank', ops: [{ at: ['recs', 0, 'k'], to: [1] }] },
    { name: 'a fractional depth', ops: [{ at: ['recs', 0, 'depth'], to: 1.5 }] },
    { name: 'a malformed pool', ops: [{ at: ['recs', 0, 'pool'], to: [1] }] },
    { name: 'a negative position', ops: [{ at: ['packed', 0, 'v'], to: [-1] }] },
    { name: 'a malformed fork point', ops: [{ at: ['packed', 0, 'F'], to: [['a', 'x']] }] },
    { name: 'a malformed cut', ops: [{ at: ['front', 'cut'], to: [[0]] }] },
    { name: 'a malformed hybrid signature', ops: [{ at: ['cp', 'isig'], to: 5 }] },
    { name: 'an event missing', ops: [{ at: ['events', 0] }] },
    { name: 'ids that are not text', ops: [{ at: ['ids', 0], to: 1 }] },
  ]
  return {
    v: 1,
    sigs: 'the wire signature of each event is "s." and its id',
    summary: 'no event gone, no event of unknown rules, no heads',
    forms,
    transfer: {
      trace: base.name,
      seed: Buffer.from(SEED).toString('base64url'),
      impl: IMPL,
      value: transfer,
      cases: cases.map(({ name, ops }) => {
        const t = parseTransfer(apply(transfer, ops))
        const check =
          t && checkTransfer(t, genesis.c.owners ?? [], genesis.id, IMPL, genesis.c.rules)
        return { name, ops, parsed: t !== null, refused: t ? check : null }
      }),
    },
  }
}
