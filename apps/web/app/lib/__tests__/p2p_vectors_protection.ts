import { droppedBy, protection, voidDevice, type KeyEv } from '../p2p/acl/keys'
import { recordId, type ChainRecord, type CreationRecord } from '../p2p/chain'
import { isRecord } from '../bytes'
import { genCase } from './acl_model_rules3/gen'
import * as M from './acl_model_rules3/model'
import { RK_TEMPLATES } from './acl_model_rules3/tplfuzz'
import { wireOf } from './p2p_acl_rules3'

// Protection traces for assets/p2p/protection.json: worlds of the reference model's recovery-key
// templates as the events the production reader takes (real keys, real creation and chain
// records), with the protection state it reads from each world, the devices each rotation drops
// and the devices that are void. Records are listed once in `pool` and named `{"$": n}` where an
// event carries them.

const SEEDS = 10

export const protectionVectors = () => {
  const pool: unknown[] = []
  const at = new Map<string, number>()
  const pooled = (x: unknown): unknown => {
    if (Array.isArray(x)) return x.map(pooled)
    if (!isRecord(x)) return x
    if (typeof x.sig === 'string' && typeof x.prev === 'string' && 'pkh' in x)
      return named(`${JSON.stringify(x)}`, x)
    if (typeof x.sig_ik === 'string') return named(JSON.stringify(x), x)
    return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, pooled(v)]))
  }
  const named = (key: string, x: unknown) => {
    let n = at.get(key)
    if (n === undefined) {
      n = pool.length
      pool.push(x)
      at.set(key, n)
    }
    return { $: n }
  }
  const sorted = (xs: Iterable<string>) => [...xs].sort()
  const worlds = RK_TEMPLATES.flatMap(template =>
    Array.from({ length: SEEDS }, (_, i) => {
      const seed = i + 1
      const w = genCase(seed, { template, rules: 3 }).w
      const ref = w.ref
      const ids = [...ref.order]
      const wire = wireOf(ref)
      const cx = wire.ctx()
      const P = protection(ids, cx)
      const X = w.state().X as ReadonlySet<string>
      const E = ids.filter(id => !X.has(id))
      const events: KeyEv[] = ids.map(id => cx.ev(id))
      const devs = new Map<string, string>()
      for (const e of events)
        if (cx.intro(e.id))
          for (const d of [e.dev, ...(Array.isArray(e.c.keep) ? (e.c.keep as string[]) : [])])
            devs.set(`${e.a} ${d}`, e.a)
      return {
        name: `${template} seed ${seed}`,
        events: events.map(e => ({ ...e, c: pooled(e.c) })),
        // The strict causal past of each event, and the events that introduce a device.
        past: Object.fromEntries(ids.map(id => [id, sorted(cx.anc(id))])),
        intro: ids.filter(id => cx.intro(id)),
        protection: {
          ids: Object.fromEntries(
            [...P.ids].map(([ik, k]) => [
              ik,
              {
                st: k.st,
                why: k.why ?? null,
                rec: k.rec,
                prim: k.prim,
                crs: k.crs,
                cr: k.cr ? recordId(k.cr as CreationRecord) : null,
                chain: k.chain.map(r => recordId(r as ChainRecord)),
                heads: k.heads,
              },
            ])
          ),
          records: Object.fromEntries(
            [...P.records].map(([key, r]) => [
              key,
              { by: r.by, head: r.head ?? null, rk: r.rk, head1: r.head1 ?? null },
            ])
          ),
          inert: sorted(P.inert),
          lineage: sorted(P.lineage),
          frozen: Object.fromEntries(P.frozen),
          rival_carriers: sorted(P.rivalCarriers),
          inert_upgrades: sorted(P.inertUpgrades),
        },
        // The events cut from the state, and what the rest reads beside the protection state.
        cut: sorted(X),
        dropped: Object.fromEntries(
          events
            .filter(e => e.t === 'primary_rotate' && !X.has(e.id))
            .map(e => [e.id, droppedBy(e, E, cx, P, M.LIM.devCap)])
        ),
        void: [...devs.keys()].sort().map(key => {
          const [a, dev] = key.split(' ')
          return { a, dev, void: voidDevice(X, cx, ids, a, dev) }
        }),
      }
    })
  )
  return { v: 1, dev_cap: M.LIM.devCap, pool, worlds }
}
