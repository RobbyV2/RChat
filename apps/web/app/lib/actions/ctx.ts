import type { NameLabeller } from '../names'
import { markedStateLabels, stateLabels } from '../state_labels'
import type { P2pApp } from '../p2p/app/runtime'
import { actionElement } from '../masked_reveal'
import { memberState, messageServer } from '../selectors'
import { OPT_BASE } from '../slices/messages'
import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import type { RChatState } from '../store_types'
import type { Message } from '../types'
import { threadKey, viewKey } from '../view'
import { isWebhookMessage } from '../webhooks'
import { bindActionHost } from './registry'
import type { ActionCtx, Target, Via } from './types'

// The open thread's list, else the open channel's or DM's.
export const currentList = (s: RChatState): string | null =>
  s.panel?.kind === 'thread' ? threadKey(s.panel.root.id) : s.view ? viewKey(s.view) : null

// The list a message belongs to: its thread's, else its channel's or DM's.
export const messageList = (m: Message): string | null =>
  m.thread_root_id !== null
    ? threadKey(m.thread_root_id)
    : m.dm_id !== null
      ? viewKey({ kind: 'dm', dmId: m.dm_id })
      : m.channel_id !== null
        ? `c${m.channel_id}`
        : null

type TargetFields = Pick<ActionCtx, 'server' | 'channel' | 'dm' | 'list' | 'message' | 'member'>

const channelIn = (s: RChatState, server: string | null, id: number | null) =>
  server === null || id === null
    ? null
    : (s.servers[server]?.channels.find(c => c.id === id) ?? null)

const dmById = (s: RChatState, id: number | null) =>
  id === null ? null : (s.dms.find(d => d.id === id) ?? null)

const serverFields = (
  s: RChatState,
  server: string | null,
  member: ActionCtx['member'],
  list = currentList(s)
): TargetFields => {
  const v = s.view
  const channel =
    v?.kind === 'channel' && v.server === server ? channelIn(s, server, v.channelId) : null
  return { server, channel, dm: null, list, message: null, member }
}

const openFields = (
  s: RChatState,
  member: ActionCtx['member'],
  list = currentList(s)
): TargetFields => {
  const v = s.view
  if (v?.kind === 'channel') return serverFields(s, v.server, member, list)
  const dm = v ? dmById(s, v.dmId) : null
  return { server: null, channel: null, dm, list, message: null, member }
}

const targetFields = (s: RChatState, t: Target): TargetFields => {
  const profile = s.profile?.user ?? null
  switch (t.kind) {
    case 'private_reply':
    case 'mail_rows':
      return { server: null, channel: null, dm: null, list: null, message: null, member: null }
    case 'message':
    case 'embed': {
      const { message } = t
      const server = messageServer(s, message)
      return {
        server,
        channel: channelIn(s, server, message.channel_id),
        dm: dmById(s, message.dm_id),
        list: t.kind === 'message' ? t.list : (messageList(message) ?? currentList(s)),
        message,
        member: t.kind === 'embed' ? profile : isWebhookMessage(message) ? null : message.author,
      }
    }
    case 'channel': {
      const { server, channel } = t
      const list = viewKey({ kind: 'channel', server, channelId: channel.id })
      return { server, channel, dm: null, list, message: null, member: profile }
    }
    case 'dm':
    case 'call': {
      const { dm } = t
      const list = viewKey({ kind: 'dm', dmId: dm.id })
      return { server: null, channel: null, dm, list, message: null, member: dm.other }
    }
    case 'member':
      return serverFields(s, t.server, t.user)
    case 'server':
    case 'category':
    case 'separator':
      return serverFields(s, t.server, profile)
    case 'role':
    case 'voice_guest':
      return serverFields(s, t.server, null)
    case 'selection':
    case 'header':
      return openFields(s, profile, t.list)
    case 'none':
    case 'folder':
    case 'rail_account':
    case 'visited_room':
    case 'trust':
    case 'network':
    case 'home':
    case 'dm_list':
    case 'timestamp':
    case 'link':
    case 'rich_embed':
    case 'inbox':
    case 'thread':
    case 'card':
      return openFields(s, profile)
    case 'fed_host':
    case 'picture':
    case 'file':
    case 'composer':
    case 'scheduled':
    case 'p2p_contact':
    case 'p2p_server':
    case 'p2p_channel':
    case 'p2p_member':
    case 'p2p_voice_guest':
    case 'p2p_role':
    case 'p2p_category':
    case 'p2p_separator':
    case 'webhook':
    case 'out_webhook':
    case 'e2ee_device':
    case 'e2ee_peer_device':
    case 'widget_message':
    case 'p2p_message':
    case 'p2p_pin_line':
    case 'p2p_call':
    case 'p2p_badge':
    case 'p2p_home':
    case 'linked_device':
    case 'application_grant':
    case 'personal_token':
    case 'remembered_device':
    case 'account_session':
    case 'sign_in':
      return openFields(s, null)
  }
}

const ctxWith = (
  acct: AccountSession,
  s: RChatState,
  target: Target,
  via: Via,
  element: Element | null | undefined,
  identity: P2pApp | null
): ActionCtx => ({
  acct,
  identity,
  mark: acct.lifetime.sessionMark(),
  s,
  via,
  target,
  ...targetFields(s, target),
  ...(element ? { element } : {}),
})

// A context made while a menu opens or a palette key runs carries the element it is for.
export const ctxFor = (
  s: RChatState,
  target: Target,
  via: Via,
  acct = client.shown(),
  identity: P2pApp | null = acct.identities.viewed() ?? null
): ActionCtx => ctxWith(acct, s, target, via, actionElement(), identity)

export const paletteCtx = (s: RChatState, acct = client.shown()) =>
  ctxFor(s, { kind: 'none' }, 'palette', acct)

// New messages reach a list only while it is open, attached and caught up.
const liveList = (s: RChatState, key: string) =>
  s.wsStatus === 'green' &&
  !s.newer[key]?.more &&
  !s.stale[key] &&
  ((s.view !== null && viewKey(s.view) === key) ||
    (s.panel?.kind === 'thread' && threadKey(s.panel.root.id) === key))

// A message is gone when its loaded list lacks it inside its window, or above it while the list
// is live. A server that isn't loaded keeps the target's channel and categories. A file card is
// gone once it leaves the page.
const freshTarget = (s: RChatState, t: Target): Target | null => {
  switch (t.kind) {
    case 'message': {
      const id = t.message.id
      const list = Object.hasOwn(s.messages, t.list) ? s.messages[t.list] : null
      const root = s.panel?.kind === 'thread' && s.panel.root.id === id ? s.panel.root : null
      const fresh = list?.find(m => m.id === id) ?? root
      if (fresh) return { ...t, message: fresh }
      if (!list) return t.list === threadKey(id) ? null : t
      const last = list.at(-1)?.id ?? 0
      const inside = list.length > 0 && list[0].id < id && id < last
      const above = id > last && id < OPT_BASE && liveList(s, t.list)
      return inside || above ? null : t
    }
    case 'member':
      return t.server !== null && memberState(s, t.server, t.user.username) === null ? null : t
    case 'channel': {
      if (!s.servers[t.server]) return t
      const channel = channelIn(s, t.server, t.channel.id)
      return channel && { ...t, channel }
    }
    case 'category': {
      const all = s.servers[t.server]?.categories
      const category = all?.find(c => c.id === t.category.id)
      return !all ? t : category ? { ...t, category } : null
    }
    case 'separator': {
      const all = s.servers[t.server]?.separators
      const separator = all?.find(x => x.id === t.separator.id)
      return !all ? t : separator ? { ...t, separator } : null
    }
    case 'role': {
      const all = s.servers[t.server]?.roles
      return !all || all.some(r => r.id === t.role.id) ? t : null
    }
    case 'dm':
    case 'call': {
      const dm = dmById(s, t.dm.id)
      return dm && { ...t, dm }
    }
    case 'embed': {
      const list = messageList(t.message)
      if (!list) return t
      const held = freshTarget(s, { kind: 'message', message: t.message, list })
      if (held?.kind !== 'message') return null
      const e = held.message.embeds.find(x => x.ord === t.ord)
      return e ? { ...t, message: held.message, banner: t.banner && !e.banner_removed } : null
    }
    case 'linked_device':
    case 'application_grant':
    case 'personal_token':
    case 'remembered_device':
    case 'account_session':
    case 'composer':
    case 'scheduled':
    case 'file':
      return t.now() ? t : null
    default:
      return t
  }
}

// The same context on the store's current state, or null when its target is gone. The element
// stays only while it is still on the page.
export const refreshCtx = (ctx: ActionCtx): ActionCtx | null => {
  if (ctx.mark !== ctx.acct.lifetime.sessionMark()) return null
  if (ctx.identity && ctx.acct.identities.get(ctx.identity.localId) !== ctx.identity) return null
  const s = ctx.acct.store.getState()
  const t = freshTarget(s, ctx.target)
  if (!t) return null
  return ctxWith(
    ctx.acct,
    s,
    t,
    ctx.via,
    ctx.element?.isConnected ? ctx.element : null,
    ctx.identity ?? null
  )
}

bindActionHost({
  refresh: refreshCtx,
  show: (ctx, feedback) => {
    const palette = client.palette.store
    const { actor, open } = palette.getState()
    if (ctx.via === 'palette' && open && actor === ctx.acct) {
      palette.setState({ feedback })
      return () => {
        if (palette.getState().feedback === feedback) palette.setState({ feedback: null })
      }
    }
    return client.toasts.feedback(feedback, ctx.acct.lifetime.sessionMark())
  },
  gone: ctx => {
    if (ctx.mark === ctx.acct.lifetime.sessionMark())
      ctx.acct.store.getState().showToast("That's no longer available")
  },
})

// Labels for the names an action shows: streamer mode and the viewer's filter of this account.
export const labelsOf = (ctx: Pick<ActionCtx, 's'>): NameLabeller => stateLabels(ctx.s)

// Labels of rows the menus draw marked as a name (`name: true`).
export const markedLabelsOf = (ctx: Pick<ActionCtx, 's'>): NameLabeller => markedStateLabels(ctx.s)
