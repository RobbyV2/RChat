import { describe, expect, test } from 'bun:test'
import { ContentView, type ContentEv } from '../p2p/acl/visibility'
import { P } from '../p2p/acl/rules'
import { AclWorld, devOwner } from './p2p_acl_world'
import { prng } from './p2p_net'

// The content view kept up to date as content comes and goes (storage drops it, or takes it
// back after deciding it) answers as a view built afresh from what is held, without being built
// again.

const answers = (v: ContentView, held: readonly ContentEv[]) =>
  held.map(m => [m.id, v.hidden(m), v.dropKind(m), v.mayHide(m), v.inHistory(m, devOwner('U1'))])

describe('incremental content view', () => {
  test('random adds, drops and takebacks over 10,000 content events answer as a fresh view', () => {
    const rand = prng(11)
    const w = new AclWorld({ model: false })
    w.genesis('O1', ['O'], P.Invite | P.ViewChannel | P.SendMessages)
    w.channel('O1')
    const devs = ['U1', 'V1', 'X1', 'Y1', 'Z1']
    for (const d of devs) {
      w.ok('O1', 'add', { to: devOwner(d) })
      w.ok(d, 'join')
    }
    const mod = w.ok('O1', 'role_create', { pos: 2, bits: P.ManageMessages }).id
    w.ok('O1', 'assign', { to: devOwner('V1'), role: mod })
    const pick = <T>(xs: readonly T[]) => xs[Math.floor(rand() * xs.length)]
    const all: ContentEv[] = []
    for (let i = 0; i < 10_000; i++) {
      const d = pick(devs)
      const msgs = all.filter(m => m.t === 'msg')
      const r = rand()
      if (i === 3000) w.ok('O1', 'kick', { to: devOwner('Y1') })
      if (i === 7000) w.ok('O1', 'kick', { to: devOwner('Z1') })
      if (r < 0.7 || !msgs.length) all.push(w.content(d, 'msg', { body: `m${i}` }))
      else if (r < 0.8)
        all.push(w.content(d, 'react', { target: pick(msgs).id, key: 'k', on: true }))
      else if (r < 0.87) all.push(w.content(pick([d, 'V1']), 'redact', { target: pick(msgs).id }))
      else if (r < 0.93) all.push(w.content(d, 'edit', { target: pick(msgs).id, body: 'e' }))
      else all.push(w.content('V1', 'pin', { target: pick(msgs).id, on: true }))
    }
    const acl = w.ref.acl
    let held = all.slice(0, 6000)
    const view = new ContentView(acl, held)
    let built = 0
    for (let round = 0; round < 12; round++) {
      // Storage drops some, takes back some it had decided, and more arrives.
      const out = new Set(held.filter(() => rand() < 0.05).map(m => m.id))
      view.remove(out)
      held = held.filter(m => !out.has(m.id))
      const back = held.filter(() => rand() < 0.01).map(m => m.id)
      view.remove(back)
      const backSet = new Set(back)
      held = held.filter(m => !backSet.has(m.id))
      for (const m of all.slice(6000 + round * 300, 6000 + (round + 1) * 300)) {
        view.add(m)
        held.push(m)
      }
      const fresh = new ContentView(acl, held)
      built++
      expect(answers(view, held)).toEqual(answers(fresh, held))
    }
    expect(built).toBe(12)
  }, 600_000)
})
