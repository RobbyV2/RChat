import type { P2pApp } from '../p2p/app/runtime'
import type { P2pState } from '../p2p/app/store'
import { displayName } from '../p2p/contacts'
import { KEPT_BYTES, KEPT_TOTAL, type KeptRecord, type RoomRecord } from '../p2p/db'
import { dmRoomId } from '../p2p/dm'
import { keyId } from '../p2p/keys'
import type { ServerView } from '../p2p/server/types'
import { policyOf } from '../policy'
import { ownerOf } from './owner'

type Scope = Pick<
  KeptRecord,
  'id' | 'kind' | 'room' | 'channel' | 'name' | 'owners' | 'generation' | 'predecessor'
> & {
  gap: boolean
  forum?: boolean
}

function generation(servers: Record<string, ServerView>, server: ServerView) {
  const seen = new Set([server.id])
  let prev = server.prev
  while (prev && !seen.has(prev)) {
    seen.add(prev)
    prev = servers[prev]?.prev
  }
  return seen.size
}

// Use the live ACL projection. The underlying database can contain a former
// membership or a private channel the identity can no longer see.
export function historyScopes({
  servers,
  rooms,
  contacts,
  me,
}: Pick<P2pState, 'servers' | 'rooms' | 'contacts' | 'me'>) {
  const list: Scope[] = []
  if (!me) return list
  const peers = new Map(
    contacts.filter(c => c.state === 'mutual' && !c.ignored).map(c => [c.ik, c])
  )
  const dms: Scope[] = []
  for (const room of Object.values(rooms)) {
    const contact = peers.get(room.peer)
    if (!contact || dmRoomId(me, room.peer) !== room.id) continue
    dms.push({
      id: 'dm:' + room.id,
      room: room.id,
      kind: 'dm',
      gap: room.gap,
      name: displayName(contact),
      owners: [],
      generation: 1,
    })
  }
  list.push(
    {
      id: 'dms',
      room: '',
      kind: 'dms',
      name: 'All direct messages',
      gap: dms.some(d => d.gap),
      owners: [],
      generation: 1,
    },
    ...dms
  )
  for (const v of Object.values(servers)) {
    if (v.me !== 'join' || v.awaitingAcl || v.disputed || v.upgraded || v.conflict || v.checkpoint)
      continue
    const scope: Scope = {
      id: 'room:' + v.id,
      kind: 'server',
      room: v.id,
      name: v.name,
      owners: [...new Set(v.owner ? [v.owner, ...v.owners] : v.owners)],
      gap: v.gap,
      generation: generation(servers, v),
      ...(v.prev ? { predecessor: v.prev } : {}),
    }
    list.push(scope)
    for (const c of v.channels) {
      if (c.kind === 'voice' || c.gone) continue
      list.push({
        ...scope,
        id: 'chan:' + v.id + ':' + c.id,
        channel: c.id,
        name: v.name + ' / #' + c.name,
        forum: c.kind === 'forum',
      })
    }
  }
  return list
}

// Keep an existing identity's writer. Never reopen its database from a
// reader tab or write after leadership or the account session changed.
async function heldHistory(app: P2pApp) {
  const db = app.store
  const { me, account } = app.useP2p.getState()
  const generation = app.gen
  const assertWriter = () => {
    const owned = ownerOf(app.owner)
    const state = app.useP2p.getState()
    if (
      !app.isCurrent() ||
      !owned ||
      owned.owner.signal.aborted ||
      !app.owner.store.getState().settings.p2p ||
      app.owner.identities.get(app.localId) !== app ||
      app.gen !== generation ||
      app.store !== db ||
      !db ||
      !state.enabled ||
      state.reader ||
      state.elsewhere ||
      !me ||
      state.me !== me ||
      state.account !== account ||
      owned.owner.username !== account
    )
      throw Error('Open P2P storage in the tab running this identity.')
    return state
  }
  assertWriter()
  if (!db || !me || !account) throw Error('No active P2P identity.')
  const self = await db.self()
  if (!self || self.moved || self.moving || keyId(self.ik.pk) !== me)
    throw Error('This P2P identity has moved or changed.')
  assertWriter()
  const owns = (set: KeptRecord) =>
    set.account === account && set.identity.local === app.localId && set.identity.ik === me
  return { db, me, account, owns, assertWriter, epoch: self.succession ? 2 : 1 }
}

// The durable selection permits another normal sync window only while
// this login can still read the room and its kept budget has room to grow.
export async function continuePeerHistory(app: P2pApp, room: RoomRecord): Promise<boolean> {
  try {
    const { db, owns, assertWriter } = await heldHistory(app)
    const [sets, count, bytes] = await Promise.all([
      db.kept(),
      db.meta<number>(KEPT_TOTAL),
      db.meta<number>(KEPT_BYTES),
    ])
    const state = assertWriter()
    if (
      (count ?? 0) >= app.limits.dag.keptCap ||
      (bytes ?? 0) >= app.limits.dag.keptBytes ||
      policyOf(app.owner.store.getState())?.values.bulk === false
    )
      return false
    const scopes = historyScopes(state).filter(s => s.room === room.id)
    if (!scopes.length) return false
    return sets.some(
      set =>
        set.state === 'active' &&
        owns(set) &&
        ((room.kind === 'dm' && set.kind === 'dms') || scopes.some(s => s.id === set.id))
    )
  } catch {
    return false
  }
}

export async function peerHistoryStatus(app: P2pApp) {
  const { db, owns, assertWriter } = await heldHistory(app)
  const status = await db.keptStatus(app.limits)
  assertWriter()
  return { ...status, sets: status.sets.filter(owns) }
}

export async function updatePeerHistory(
  app: P2pApp,
  id: string,
  action: 'keep' | 'release' | 'refresh'
) {
  const { db, me, account, owns, assertWriter, epoch } = await heldHistory(app)
  const old = (await db.kept()).find(s => s.id === id)
  const state = assertWriter()
  if (old && !owns(old)) throw Error('This copy belongs to an earlier identity.')
  if (action === 'release') {
    if (old) await db.removeKept(id, app.limits)
    return
  }
  if (policyOf(app.owner.store.getState())?.values.bulk === false)
    throw Error('Downloads are disabled for this account.')
  const scope = historyScopes(state).find(s => s.id === id)
  if (!scope) throw Error('This conversation is no longer available.')
  if (action === 'keep' && !old) {
    const { gap: _gap, forum: _forum, ...origin } = scope
    await db.activateKept(
      {
        ...origin,
        account,
        identity: { local: app.localId, name: state.name, ik: me, epoch },
        started: app.owner.time.now(),
        synced: null,
        state: 'active',
        keepAll: [],
        held: 0,
        bytes: 0,
      },
      app.limits
    )
  }
  const scopes = historyScopes(assertWriter())
  if (!scopes.some(s => s.id === id) || policyOf(app.owner.store.getState())?.values.bulk === false)
    return
  if (scope.kind === 'server') app.p2pServer.loadOlderHistory(scope.room)
  else
    for (const d of scopes) {
      if (d.kind === 'dm' && (id === 'dms' || d.id === id)) app.dms?.loadOlder(d.room)
    }
}
