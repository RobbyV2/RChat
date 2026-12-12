import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { InboxEntry, InboxOrigin, InboxPost } from '../inbox'
import type { InboxItem } from '../types'
import { viewKey, type View } from '../view'
import { hostedPostRefusal } from '../hosted_slowmode'
import { limitsOf } from '../instance_limits'
import { outgoing } from '../link_safety'
import { hostedSwitches, offHere, roomSwitches } from '../place/features'
import { postLabel, textPost } from '../place/text_post'
import { channelCan, myTimeoutEnds } from '../selectors'
import { p2pTimerKey, timerFor } from '../disappearing'
import type { P2pApp } from '../p2p/app/runtime'
import { chatKey, threadKey } from '../p2p/app/store'
import type { PingRec } from '../p2p/inbox'
import { isKeyedAuthor, isWebhookMessage } from '../webhooks'

const unavailable = () => new Error('Conversation unavailable')

function hostedPlace(item: InboxItem): View | null {
  if (!item.scope || !/^[cd][1-9]\d*$/.test(item.scope)) return null
  const id = Number(item.scope.slice(1))
  if (!Number.isSafeInteger(id)) return null
  if (item.scope.startsWith('d')) return item.server === null ? { kind: 'dm', dmId: id } : null
  return item.server ? { kind: 'channel', server: item.server, channelId: id } : null
}

function hostedPost(acct: AccountSession, item: InboxItem, view: View): InboxPost | null {
  const s = acct.store.getState()
  const now = acct.time.now()
  const root = item.thread_root_id
  if (hostedPostRefusal(s, viewKey(view), now)) return null
  if (view.kind === 'channel') {
    const { server, channelId } = view
    if (
      !s.me?.servers.some(v => v.name === server) ||
      myTimeoutEnds(s, server, now) ||
      !s.servers[server]?.channels.some(c => c.id === channelId && c.kind === 'text') ||
      !channelCan(s, server, channelId).send ||
      (root !== null && offHere(hostedSwitches(s, server, channelId), 'threads'))
    )
      return null
  } else {
    const dm = s.dms.find(d => d.id === view.dmId)
    if (
      !dm ||
      dm.closed ||
      dm.is_self ||
      dm.other.username !== item.actor.username ||
      (root !== null && offHere(hostedSwitches(s, null), 'dm_threads'))
    )
      return null
  }
  const mode = textPost(s, view, root)
  if (!mode) return null
  return {
    protection: mode.label,
    async send(text, signal, current) {
      if (!current() || signal.aborted || [...text].length > limitsOf(s.instance).message_chars)
        throw unavailable()
      await s.postText(view, root, outgoing(s.linkPrefs, text), null)
    },
  }
}

export function hostedOrigin(acct: AccountSession, entry: InboxEntry): InboxOrigin | null {
  const item = entry.raw as InboxItem
  const s = acct.store.getState()
  if (
    !s.me ||
    s.guest ||
    s.streamer ||
    isKeyedAuthor(item.actor.username) ||
    s.blocked[item.actor.username] ||
    !acct.deliveryLock.holds(acct.conn.origin, s.me.username)
  )
    return null
  const owner = { identity: s.me.username, label: s.me.display_name || s.me.username }
  if (item.source === 'friend') return { ...owner, post: null }
  const view = hostedPlace(item)
  if (!view || !item.message_id || !Number.isSafeInteger(item.message_id) || item.message_id < 1)
    return null
  if (view.kind === 'channel') {
    if (!s.me.servers.some(server => server.name === view.server)) return null
  } else if (
    !s.dms.some(
      d => d.id === view.dmId && !d.closed && !d.is_self && d.other.username === item.actor.username
    )
  )
    return null
  const root = item.thread_root_id
  if (root !== null && (!Number.isSafeInteger(root) || root <= 0)) return null
  const id = item.message_id
  return {
    ...owner,
    post: hostedPost(acct, item, view),
    async verify() {
      // Inbox excerpts omit webhook, follow, expiry and system markers. Resolve the original
      // through the account's read-history gate before permitting an outside effect.
      const page = { around: id, limit: 1 }
      const list = await acct.lifetime.live(
        sendTo(
          acct,
          root !== null
            ? ask.threadMessages(root, page)
            : view.kind === 'dm'
              ? ask.dmMessages(view.dmId, page)
              : ask.channelMessages(view.channelId, page)
        )
      )
      const m = list.find(message => message.id === id)
      return (
        !!m &&
        !isWebhookMessage(m) &&
        !m.follow &&
        !m.unreadable &&
        m.kind === 'user' &&
        (m.expires_at === null || m.expires_at * 1000 > acct.time.now()) &&
        m.author.username === (entry.kind === 'reaction' ? owner.identity : item.actor.username) &&
        m.thread_root_id === root &&
        (view.kind === 'dm' ? m.dm_id === view.dmId : m.channel_id === view.channelId)
      )
    },
  }
}

function peerPost(app: P2pApp, p: PingRec): InboxPost | null {
  const { room, ch, thread: root } = p
  // The draft key grammar has two separators. Never reinterpret untrusted IDs as a target.
  if ([room, ch, root].some(id => id != null && (!id || /[/#]/.test(id)))) return null
  const s = app.useP2p.getState()
  const owner = app.owner.store.getState()
  const v = ch === null ? null : s.servers[room]
  const now = app.owner.time.now()
  if (ch === null) {
    if (
      s.rooms[room]?.full ||
      s.rooms[room]?.peer !== p.actor ||
      !s.contacts.some(c => c.ik === p.actor && c.state === 'mutual')
    )
      return null
  } else {
    const channel = v?.channels.find(c => c.id === ch && !c.gone)
    if (
      !v ||
      v.me !== 'join' ||
      v.awaitingAcl ||
      v.readOnly ||
      v.upgraded ||
      v.full ||
      (v.timedOutUntil ?? 0) > now ||
      !channel ||
      channel.kind !== 'text' ||
      !channel.send ||
      channel.memberPosts === false ||
      (s.slowUntil[chatKey({ room, ch })] ?? 0) > now
    )
      return null
  }
  if (root && offHere(roomSwitches(v, owner.settings, ch), ch ? 'threads' : 'dm_threads'))
    return null
  const key = root ? threadKey({ room, ch, root }) : chatKey({ room, ch })
  const timer = ch === null ? timerFor(owner.dmTimers, p2pTimerKey(room)) : 0
  return {
    protection: postLabel(ch === null ? 'P2P direct message' : 'P2P channel', timer),
    async send(text, signal, current) {
      if (!current() || signal.aborted) throw unavailable()
      await app.p2pDm.post(key, outgoing(owner.linkPrefs, text), {
        signal,
        current: () =>
          current() &&
          app.useP2p.getState().me === s.me &&
          (ch !== null ||
            timerFor(app.owner.store.getState().dmTimers, p2pTimerKey(room)) === timer),
      })
    },
  }
}

export function peerOrigin(app: P2pApp, entry: InboxEntry): InboxOrigin | null {
  const s = app.useP2p.getState()
  const owner = app.owner.store.getState()
  const p = entry.raw as PingRec
  if (
    !app.isCurrent() ||
    !s.me ||
    !s.enabled ||
    s.reader ||
    s.elsewhere ||
    s.status === 'moved' ||
    s.movingAt !== null ||
    !owner.me ||
    owner.guest ||
    owner.streamer ||
    !owner.settings.p2p ||
    s.account !== owner.me.username ||
    (p.ch === null && !s.contacts.some(c => c.ik === p.actor && c.state === 'mutual'))
  )
    return null
  return { identity: s.me, label: s.name || 'P2P identity', post: peerPost(app, p) }
}
