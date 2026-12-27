import { isRecord } from '../../bytes'
import { checkBadge, type MixedBridge } from '../../letters/mixed_auth'
import type { Message } from '../frames'
import type { P2pNode } from '../node'
import type { Clock, Session } from '../session'
import { RateWindow } from '../rate'
import { malformed, unentitled, volume } from '../strike'
import {
  blind,
  checkPath,
  fieldFor,
  isId,
  MAX_DEPTH,
  incomingObject,
  isAccount,
  type Field,
  type SignedMessage,
} from './objects'
import { isContact, type DeliveryJob } from './store'
import { MAX_SNAPSHOTS, SNAPSHOT_BYTES } from './snapshots'

// One recipient per push. Objects travel as the original LetterObject protobuf
// bytes. Long paths are split well below the session message limit. No part is
// exposed or forwarded until the whole path authenticates.
const PAGE = 320 * 1024
const MAX_PATH_BYTES = 16 * 1024 * 1024
export const fits = (path: SignedMessage[]) =>
  path.reduce(
    (n, m) => n + m.wire.length + (m.snapshots?.reduce((s, w) => s + w.length, 0) ?? 0),
    0
  ) <= MAX_PATH_BYTES

export function* pushes(path: SignedMessage[], job: DeliveryJob, carrier?: string) {
  const { id, peer, via } = job
  const to = blind(path[0].core.salt, peer)
  let start = 0
  const snapshots = path[0].snapshots
  if (snapshots?.length) {
    // Each snapshot page repeats the same forward root. Old readers ignore
    // that object kind. A new reader authenticates the full set before landing.
    let offset = 0
    while (offset < snapshots.length) {
      const chunk: string[] = []
      const objects = [path[0].wire]
      let size = objects[0].length
      for (const wire of snapshots.slice(offset)) {
        if (chunk.length && size + wire.length > PAGE) break
        chunk.push(wire)
        size += wire.length
      }
      if (!chunk.length) throw new Error('This snapshot is too large.')
      const snapshotMore = offset + chunk.length < snapshots.length
      if (!snapshotMore) {
        for (const m of path.slice(1)) {
          if (size + m.wire.length > PAGE) break
          objects.push(m.wire)
          size += m.wire.length
        }
      }
      const more = snapshotMore || objects.length < path.length
      yield {
        t: 'letter_push',
        bundle: {
          id,
          to,
          via,
          start,
          objects,
          more,
          snapshots: chunk,
          snapshotStart: offset,
          snapshotMore,
          ...(carrier && !more ? { carrier } : {}),
        },
      }
      offset += chunk.length
      if (!snapshotMore) start = objects.length
    }
  }
  while (start < path.length) {
    const objects: string[] = []
    let size = 0
    for (let i = start; i < path.length; i++) {
      const wire = path[i].wire
      if (size + wire.length > PAGE) break
      objects.push(wire)
      size += wire.length
    }
    if (!objects.length) throw new Error('This letter is too large.')
    const more = start + objects.length < path.length
    yield {
      t: 'letter_push',
      bundle: { id, to, via, start, objects, more, ...(carrier && !more ? { carrier } : {}) },
    }
    start += objects.length
  }
}

export interface Delivery {
  path: SignedMessage[]
  via: Field
  source: string
  carrier?: boolean
}

interface PartialPath {
  id: string
  to: string
  via: Field
  path: SignedMessage[]
  size: number
  root?: string
  snapshots?: string[]
}

export function receiver(node: P2pNode, clock: Clock, perMinute: number, bridge?: MixedBridge) {
  const rate = new RateWindow(60_000, perMinute)
  let active: PartialPath | undefined
  return async (msg: Message, session: Session): Promise<Delivery | string | null> => {
    const peer = session.remote?.ik
    if (!peer || !isContact(node.contact(peer))) throw unentitled('letter')
    const b = msg.bundle
    if (
      !isRecord(b) ||
      !isId(b.id) ||
      typeof b.to !== 'string' ||
      b.to.length !== 22 ||
      (b.via !== 'to' && b.via !== 'cc' && b.via !== 'bcc') ||
      !Array.isArray(b.objects) ||
      !b.objects.length ||
      b.objects.length > MAX_DEPTH ||
      (b.carrier !== undefined &&
        (typeof b.carrier !== 'string' || b.carrier.length > 12000 || b.more)) ||
      typeof b.more !== 'boolean'
    )
      throw malformed('letter_push')
    const snaps = b.snapshots
    // Single-page bundles need no paging fields.
    const offset = b.snapshotStart === undefined ? 0 : b.snapshotStart
    const pending = b.snapshotMore === undefined ? false : b.snapshotMore
    if (
      snaps !== undefined
        ? !Array.isArray(snaps) ||
          snaps.length > MAX_SNAPSHOTS ||
          b.start !== 0 ||
          (pending && (!snaps.length || b.objects.length !== 1)) ||
          typeof b.objects[0] !== 'string' ||
          typeof pending !== 'boolean' ||
          (pending && !b.more) ||
          !Number.isSafeInteger(offset)
        : b.snapshotStart !== undefined || b.snapshotMore !== undefined
    )
      throw malformed('letter snapshot page')
    const now = clock.now()
    const count = b.objects.length + (Array.isArray(snaps) ? snaps.length : 0)
    if (rate.count(now) + count > rate.limit) throw volume('letter_push')
    rate.note(now, count)
    const part: PartialPath | undefined =
      b.start === 0 && offset === 0 ? { id: b.id, via: b.via, to: b.to, path: [], size: 0 } : active
    active = undefined
    if (
      !part ||
      part.id !== b.id ||
      part.path.length !== b.start ||
      part.to !== b.to ||
      part.via !== b.via ||
      part.path.length + b.objects.length > MAX_DEPTH
    )
      throw malformed('letter_push order')
    if (Array.isArray(snaps)) {
      const values = (part.snapshots ??= [])
      if (
        values.length !== offset ||
        values.length + snaps.length > MAX_SNAPSHOTS ||
        (part.root && part.root !== b.objects[0]) ||
        b.objects[0].length > 200_000
      )
        throw malformed('letter snapshot order')
      part.root = b.objects[0]
      for (const raw of snaps) {
        if (
          typeof raw !== 'string' ||
          raw.length > 200_000 ||
          (part.size += raw.length) > Math.ceil((SNAPSHOT_BYTES * 4) / 3)
        )
          throw volume('letter snapshots')
        values.push(raw)
      }
      if (pending) {
        active = part
        return null
      }
    }
    for (const wire of b.objects) {
      if (typeof wire !== 'string' || (part.size += wire.length) > MAX_PATH_BYTES)
        throw volume('letter_push')
      const m = await incomingObject(
        wire,
        node,
        bridge,
        part.path.length ? undefined : part.snapshots
      )
      if (m === null) return null
      if (typeof m === 'string') return b.id
      part.path.push(m)
    }
    if (b.more) {
      active = part
      return null
    }
    const path = part.path
    checkPath(path)
    const direct = path.at(-1)!
    const salt = path[0].core.salt
    if (
      direct.id !== b.id ||
      direct.from === node.ik ||
      b.to !== blind(salt, node.ik) ||
      b.via !== fieldFor(direct, salt, node.ik)
    )
      throw unentitled('letter recipient')
    // An account's own badge-bound session can deliver its original envelope.
    // A passer never gets this authorization, even on a later hop of the same path.
    if (typeof b.carrier === 'string') {
      if (!bridge || !isAccount(direct.from)) throw unentitled('letter carrier')
      await checkBadge(bridge, b.carrier, peer, Math.floor(now / 1000), direct.from)
      return { path, via: b.via, source: peer, carrier: true }
    }
    // A third-party passer and the destination must both be publicly named
    // on this exact message, not just an ancestor.
    if (
      peer !== direct.from &&
      (path[0].snapshots?.length || b.via === 'bcc' || fieldFor(direct, salt, peer) === 'bcc')
    )
      throw unentitled('letter pass')
    return { path, via: b.via, source: peer }
  }
}
