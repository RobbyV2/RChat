import { isRecord } from '../../bytes'
import { serverWire } from '../db'
import { certified, type DeviceEvidence } from '../follow_proof'
import type { CheckedWire2, WireV2 } from '../event_v2'
import type { ServerCtx } from './context'

const all = (cx: ServerCtx, room: string, kind: string) =>
  cx.db.getAllFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, kind, ''], [room, kind, '￿'])
  )

export class FollowEvidence {
  private known = new Map<string, DeviceEvidence>()

  async forDevice(cx: ServerCtx, room: string, w: CheckedWire2): Promise<DeviceEvidence | null> {
    const key = room + '|' + w.ev.a + '|' + w.ev.dev
    const cached = this.known.get(key)
    if (cached) return cached
    const remember = (proof: DeviceEvidence) => {
      if (!certified(w, room, proof)) return null
      this.known.set(key, proof)
      if (this.known.size > 256) this.known.delete(this.known.keys().next().value!)
      return proof
    }
    const start = await cx.db.get('events', room)
    const g = start ? serverWire(start) : null
    if (g && Array.isArray(g.c?.owners)) {
      const owner = g.c.owners.find(
        (x: unknown) => isRecord(x) && x.ik === w.ev.a && x.dk === w.ev.dev
      )
      if (isRecord(owner) && typeof owner.dcert === 'string') {
        const proof = remember({ iprev: '', dcert: owner.dcert, genesis: g })
        if (proof) return proof
      }
    }
    const records = (await Promise.all([all(cx, room, 'join'), all(cx, room, 'device_add')])).flat()
    let rotations: WireV2[] | undefined
    for (const row of records) {
      const intro = serverWire(row)
      if (intro.ev.a !== w.ev.a || intro.ev.dev !== w.ev.dev) continue
      const bundle = intro.ev.t === 'join' ? intro.c?.idb : intro.c
      if (!isRecord(bundle) || typeof bundle.dcert !== 'string') continue
      const proof = { iprev: intro.ev.iprev ?? '', dcert: bundle.dcert }
      const plain = remember(proof)
      if (plain) return plain
      rotations ??= (await all(cx, room, 'primary_rotate'))
        .filter(x => x.sender === w.ev.a)
        .map(serverWire)
      // Each rotation is signed by the stable identity; carry the one naming the primary
      // that actually certified this device, including certificates made before a later rotation.
      for (const rot of rotations) {
        const changed = remember({ ...proof, rot: [rot] })
        if (changed) return changed
      }
    }
    return null
  }
}
