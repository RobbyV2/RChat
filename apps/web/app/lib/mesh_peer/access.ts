import type { P2pApp } from '../p2p/app/runtime'
import type { P2pChat } from '../p2p/app/store'
import { dmRoomId } from '../p2p/dm'
import { liveCerts, verifyCert } from '../p2p/keys'
import type { Session } from '../p2p/session'
import { channelPermsOf, P, timedOut } from '../p2p/state'
import { digestHex } from '../sha256'
import { utf8 } from '../p2p/canonical'
import { p2pMembersHidden } from '../member_list'

export type Destination = Pick<P2pChat, 'room' | 'peer' | 'ch'>

// A grant belongs to one actual identity runtime, device pair and evaluated
// ACL position. A stale room, transfer, block or permission change ends it.
export function access(app: P2pApp, target: Destination, session: Session) {
  const account = app.owner
  const { room, ch, peer } = target
  const node = app.node
  const remote = session.remote
  const state = app.useP2p.getState()
  const { guest, me, token, settings, e2ee } = account.store.getState()
  if (
    !node ||
    !remote ||
    guest ||
    !me ||
    !token ||
    !settings.p2p ||
    e2ee.device?.shared ||
    !app.isCurrent() ||
    account.mode !== 'shown' ||
    account.identities.viewed() !== app ||
    state.account !== me.username ||
    !state.enabled ||
    state.reader ||
    state.elsewhere ||
    state.me !== node.ik ||
    state.ik !== node.ik ||
    state.paused ||
    node.paused ||
    state.loading ||
    state.storageFull ||
    state.movingAt ||
    state.movedAt ||
    state.alertAt ||
    node.moved ||
    state.chat?.room !== room ||
    state.chat.ch !== ch ||
    state.chat.peer !== peer ||
    session.version !== 2 ||
    !remote.hk ||
    node.identityPin(remote.ik) !== remote.hk ||
    state.quantum[remote.ik] === 'rival' ||
    remote.ik === node.ik ||
    remote.dk === node.dk ||
    !app.store ||
    app.store.closed
  )
    return null
  const contact = node.contact(remote.ik)
  if (contact?.state === 'blocked' || contact?.ignored || contact?.warning) return null
  const certified = (ik: string, dk: string) => {
    const devices = node.anyDevicesOf(ik)
    return devices && liveCerts(devices.certs, devices.revocations).some(cert => cert.dk === dk)
  }
  if (!certified(remote.ik, remote.dk) || !certified(node.ik, node.dk)) return null
  const scope = JSON.stringify(['p2p', room, ch ?? null])
  if (!ch) {
    const dm = state.rooms[room]
    if (
      !state.home ||
      state.server ||
      peer !== remote.ik ||
      contact?.state !== 'mutual' ||
      dmRoomId(node.ik, peer) !== room ||
      dm?.peer !== peer ||
      dm.full ||
      dm.peerFull
    )
      return null
    return { scope, position: digestHex(utf8(scope)), send: true, receive: true, slow: 0 }
  }
  const servers = app.servers
  const view = state.servers[room]
  const channel = view?.channels.find(c => c.id === ch)
  if (
    !servers ||
    state.server?.room !== room ||
    state.server.ch !== ch ||
    !view ||
    view.me !== 'join' ||
    view.awaitingAcl ||
    view.joining ||
    view.readOnly ||
    view.conflict ||
    view.checkpoint ||
    view.syncing ||
    view.carry ||
    view.bridgesIn.includes(remote.ik) ||
    p2pMembersHidden(view, node.ik, ch, settings.member_lists !== false) ||
    view.upgraded ||
    view.disputed ||
    view.full ||
    !channel ||
    channel.kind !== 'text' ||
    channel.gone ||
    channel.disappear_seconds ||
    channel.memberPosts === false ||
    servers.readOnly(room)
  )
    return null
  const summary = servers.sumOf(room)
  if (
    !summary.heads.length ||
    summary.upgraded ||
    summary.rules !== view.rules ||
    summary.intake?.[ch]?.members === false
  )
    return null
  const rights = (ik: string, dk: string) => {
    const member = summary.members[ik]
    if (
      member?.m !== 'join' ||
      member.waits ||
      !member.devs.includes(dk) ||
      summary.forks.includes(dk)
    )
      return 0
    return channelPermsOf(summary, ik, ch)
  }
  const mine = rights(node.ik, node.dk)
  const theirs = rights(remote.ik, remote.dk)
  if (!(mine & P.ViewChannel) || !(theirs & P.ViewChannel)) return null
  const now = account.time.now()
  const send = !!(mine & P.SendMessages) && channel.send && !timedOut(summary, node.ik, now)
  const receive = !!(theirs & P.SendMessages) && !timedOut(summary, remote.ik, now)
  if (!send && !receive) return null
  return {
    scope,
    position: digestHex(utf8(JSON.stringify([scope, [...summary.heads].sort()]))),
    send,
    receive,
    slow: channel.exempt ? 0 : (channel.slow ?? 0),
  }
}

export function eligible(app: P2pApp, target: Destination) {
  return (
    app.node?.allReady().filter(s => {
      const r = s.remote
      return !!r && !!access(app, target, s) && r.cert.dk === r.dk && verifyCert(r.cert, r.ik)
    }) ?? []
  )
}

export function bindScope(app: P2pApp, target: Destination, session: Session) {
  const node = app.node
  const remote = session.remote
  const grant = access(app, target, session)
  if (!grant || !node || !remote || !eligible(app, target).includes(session))
    throw new Error('Choose a connected, authorized peer device.')
  const mark = app.owner.lifetime.sessionMark()
  const dk = node.dk
  const current = () => {
    if (mark.aborted || app.node !== node || node.dk !== dk || session.remote !== remote)
      return null
    const live = access(app, target, session)
    if (
      live?.position !== grant.position ||
      live.send !== grant.send ||
      live.receive !== grant.receive ||
      live.slow !== grant.slow
    )
      return null
    return live
  }
  const check = () => {
    const live = current()
    if (!live) throw new Error('Mesh access changed. Connect again.')
    return live
  }
  const ready = async () => {
    check()
    if (await node.sendingPaused()) throw new Error('This identity is moving.')
    if (!target.ch && !(await app.dms?.writable(target.room)))
      throw new Error('This conversation is not writable.')
    return check()
  }
  return { app, node, remote, target, session, current, check, ready, mark }
}

export type PeerScope = ReturnType<typeof bindScope>
