import { createHash } from 'node:crypto'
import { readdirSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { AclReplica, type Verdict } from '../p2p/acl/admit'
import { orphanDrops } from '../p2p/acl/equivocation'
import { evaluate } from '../p2p/acl/eval'
import type { EvalResult, Facts } from '../p2p/acl/facts'
import { rkey, type AclEv, type Rec } from '../p2p/acl/rules'
import { genCase } from './acl_model_rules2/gen'
import type { Ev } from './acl_model_rules2/model'
import { World } from './acl_model_rules2/world'
import { MODEL_LIMITS, testBinds, toProd } from './p2p_acl_world'

// Access traces for assets/p2p/acl.json: universes of the reference model's generator, as the
// events the production evaluator takes, with what it makes of each one and of the whole. Device
// certificates are the model's: a device belongs to the identity its name starts with.

const sorted = (s: Iterable<string>) => [...s].sort()
const sets = (m: Iterable<[string, Iterable<string>]>) =>
  [...m]
    .map(([k, v]) => [k, sorted(v)] as const)
    .filter(([, v]) => v.length)
    .sort((a, b) => (a[0] < b[0] ? -1 : 1))

const factsOf = (F: Facts) => ({
  mem: sorted(F.mem),
  ban: sorted(F.ban),
  invited: sorted(F.invited.keys()),
  pending: sorted(F.pending.keys()),
  roles: sorted(F.roles),
  pos: [...F.pos].sort(),
  bits: [...F.bits].sort(),
  holds: sets(F.holds),
  devs: sets(F.devs),
  revoked: sorted(F.revoked),
  codes: sorted(F.codes.keys()),
  profile: [...F.profile].map(([k, v]) => [k, v.name]).sort(),
  setting: F.setting?.name ?? null,
  upgraded: sorted(F.upgraded),
})

// A state as the evaluator answers it: the facts, the events cut and what cut them.
export const stateOf = (r: EvalResult) => ({
  facts: factsOf(r.facts),
  x: sorted(r.X),
  tail: sorted(r.tail),
  cut: [...r.cut].map(([k, v]) => [k, rkey(v)]).sort(),
  eff: sorted(r.eff),
})

const verdictOf = (v: Verdict | undefined) =>
  v === undefined ? 'none' : v.s === 'R' || v.s === 'M' ? `${v.s}:${v.why}` : v.s

const recOf = (r: Rec) => ({
  k: rkey(r.k),
  cls: r.cls,
  self: r.self,
  exempt: r.exempt,
  depth: r.depth,
  epoch: r.epoch,
  pool: r.pool ? [...r.pool].sort() : null,
})

const digest = (x: unknown) => createHash('sha256').update(JSON.stringify(x)).digest('base64url')

const traceOf = (name: string, mw: World) => {
  const events: AclEv[] = mw.all.map(me => toProd(me, mw.ref))
  const pr = new AclReplica({ binds: testBinds, agreed: MODEL_LIMITS })
  const first = events.map(e => verdictOf(pr.receive(e)))
  const order = [...pr.order]
  const bare = new Set<string>()
  const drops = orphanDrops(order, pr.state(), pr, [], bare)
  const final = stateOf(pr.state())
  const kept = order.filter(id => !drops.has(id))
  const hdrs = [...drops].filter(id => !bare.has(id))
  return {
    name,
    events,
    // What each event got when it arrived, and what it holds at the end (an event that waited
    // for a parent is decided later).
    received: first,
    verdicts: events.map(e => verdictOf(pr.status.get(e.id))),
    // The admission record of every admitted event but the genesis, and the digest of the state
    // it was admitted in (`JSON.stringify` of that state, SHA-256, base64url).
    records: events.flatMap(e =>
      pr.admitted(e.id) && e.t !== 'genesis'
        ? [{ id: e.id, ...recOf(pr.rec(e.id)), state: digest(stateOf(pr.rec(e.id).local)) }]
        : []
    ),
    order,
    state: final,
    batch_equal: digest(stateOf(evaluate([...order].reverse(), pr))) === digest(final),
    orphans: {
      drops: sorted(drops),
      bare: sorted(bare),
      state: drops.size ? digest(stateOf(evaluate(kept, pr, hdrs))) : null,
    },
  }
}

const toFormat3 = (events: Ev[]): Ev[] => {
  const codeByH = new Map<string, string>()
  for (const e of events)
    if (e.t === 'code' && (!codeByH.has(e.c.h) || e.id < codeByH.get(e.c.h)!))
      codeByH.set(e.c.h, e.id)
  return events.map(e => {
    const x: Ev = { ...e, c: { ...e.c } }
    if (x.t === 'device_revoke') delete x.iprev
    if (x.t === 'code_revoke' && x.c.code === undefined)
      x.c.code = codeByH.get(x.c.h) ?? `missing-${x.c.h}`
    if (x.t === 'add' && typeof x.c.code === 'string' && !x.c.code.startsWith('code.'))
      x.c.code = codeByH.get(x.c.code) ?? `missing-${x.c.code}`
    return x
  })
}

export const aclVectors = () => {
  const dir = fileURLToPath(new URL('./acl_model_rules2/fixtures', import.meta.url))
  const saved = readdirSync(dir)
    .filter(f => f.endsWith('.json'))
    .sort()
    .map(f => {
      const fx = JSON.parse(readFileSync(`${dir}/${f}`, 'utf8')) as {
        events: Ev[]
        format?: number
      }
      const w = new World()
      for (const e of fx.events[0]?.t === 'genesis' && fx.format === 3
        ? fx.events
        : toFormat3(fx.events)) {
        w.all.push(e)
        w.ref.receive(e)
      }
      return traceOf(`saved ${f.replace(/\.json$/, '')}`, w)
    })
  return {
    v: 1,
    limits: MODEL_LIMITS,
    binds: 'a device belongs to the identity its name starts with; a relayed record to its relayer',
    traces: [
      ...Array.from({ length: 80 }, (_, i) => traceOf(`seed ${i + 1}`, genCase(i + 1).w)),
      ...Array.from({ length: 20 }, (_, i) =>
        traceOf(
          `equivocation seed ${i + 1}`,
          genCase(1_000_000 + i + 1, { equivocation: true, maxAdv: 14 }).w
        )
      ),
      ...[5_019_136, 8414, 9_043_909, 8_868_407, 10_016_903].map(s =>
        traceOf(`seed ${s}`, genCase(s).w)
      ),
      ...saved,
    ],
  }
}
