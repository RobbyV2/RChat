import type { AccountSession } from '../client/session'
import { postGuestMessage } from './guest_message'
import { outgoing } from '../link_safety'
import { type PlaceTarget, placeLinkPath } from '../message_links'
import { chatKey, chatScope, threadKey, threadScope } from '../p2p/app/store'
import { identityScopeKey } from '../p2p/app/host'
import { isSelected } from '../selection'
import { isNotice } from '../system_messages'
import type { Message } from '../types'
import { viewKey, type View } from '../view'
import { instanceTarget } from '../viewing'
import { composer, type ComposerList } from './composer'
import { featureAt, isUnsupported } from './feature'
import { HostedDm, HostedServer, P2pDm, P2pRoom, type Place } from './place'
import { rows } from './rows'
import { shownOf } from './shown'

export interface HereRow {
  id: string
  message: Message
}

interface List {
  root: string | null
  scope: string
  messages: HereRow[]
  tail: boolean
  focus: string | null
}

interface Address {
  place: Place
  destination: PlaceTarget
  channel: string | null
  main: List | null
  thread: List | null
}

function hosted(account: AccountSession, view: View): Address | null {
  const s = account.store.getState()
  const channel =
    view.kind === 'channel'
      ? s.servers[view.server]?.channels.find(c => c.id === view.channelId)
      : null
  if (view.kind === 'channel') {
    const target = instanceTarget(s, view.server, view.channelId, account.conn)
    if (!target || !account.viewing.canView(target) || s.staffShut === s.view) return null
  } else if (!s.dms.some(d => d.id === view.dmId && !d.closed)) return null
  const list = (key: string, parent: Message | null): List => {
    const messages = s.messages[key] ?? []
    return {
      root: parent ? String(parent.id) : null,
      focus: s.focus[key]?.id != null ? String(s.focus[key].id) : null,
      scope: key,
      tail: !s.newer[key]?.more && !s.stale[key],
      messages: (parent ? [parent, ...messages] : messages)
        .filter(m => !isNotice(m) && !Object.hasOwn(s.blocked, m.author.username))
        .map(message => ({ id: String(message.id), message })),
    }
  }
  const root = s.panel?.kind === 'thread' ? s.panel.root : null
  return {
    place:
      view.kind === 'channel'
        ? HostedServer.open(account, view.server)
        : HostedDm.open(account, view.dmId),
    destination: view,
    channel: view.kind === 'channel' ? String(view.channelId) : null,
    main: channel?.kind === 'voice' ? null : list(viewKey(view), null),
    thread:
      root && (view.kind === 'dm' ? root.dm_id === view.dmId : root.channel_id === view.channelId)
        ? list('t' + root.id, root)
        : null,
  }
}

const peer = (app: P2pRoom['app']): Address | null => {
  const s = app.useP2p.getState()
  if (
    !app.isCurrent() ||
    !s.me ||
    !s.enabled ||
    s.reader ||
    s.elsewhere ||
    s.status === 'moved' ||
    s.movingAt !== null
  )
    return null
  const room = s.server?.room ?? s.chat?.room
  if (!room) return null
  const server = s.server !== null
  const ch = s.server?.ch ?? null
  const v = server ? s.servers[room] : undefined
  if (server && (!v || v.me !== 'join' || v.awaitingAcl || v.readOnly)) return null
  if (ch && (!app.peerVisible(s, room, ch) || !v?.channels.some(c => c.id === ch && !c.gone)))
    return null
  const place = (list: ComposerList) =>
    server ? P2pRoom.open(app, room, list) : P2pDm.open(app, room, list)
  const list = (kind: ComposerList, root: string | null): List => {
    const at = root ? threadScope({ room, ch, root }) : chatScope(room, ch)
    return {
      root,
      focus: s.focus?.room === (root ? threadKey({ room, ch, root }) : room) ? s.focus.id : null,
      scope: identityScopeKey(app.localId, at),
      tail: kind === 'thread' || !s.chat?.newer,
      messages: shownOf(place(kind))
        .get()
        .rows.filter(
          ({ p }) =>
            !p.unavailable &&
            !p.unreadable &&
            !p.removed &&
            !p.slowHidden &&
            !p.archived &&
            !p.system &&
            !p.pending &&
            !p.failed
        )
        .map(({ p, m }) => ({ id: p.id, message: m })),
    }
  }
  const chat = s.chat?.room === room && (s.chat.ch ?? null) === ch
  const threads = s.panel === 'thread' && s.thread?.room === room && s.thread.ch === ch
  return {
    place: place('main'),
    destination: { kind: 'peer', room, ch, event: null },
    channel: ch,
    main:
      chat && (!server || (!!ch && v?.channels.find(c => c.id === ch)?.kind === 'text'))
        ? list('main', null)
        : null,
    thread: threads ? list('thread', s.thread!.root) : null,
  }
}

const addressOf = (account: AccountSession) => {
  if (account.mode !== 'shown') return null
  const app = account.identities.viewed()
  if (app && account.identities.coversView()) return peer(app)
  const { home, view } = account.store.getState()
  return !home && view ? hosted(account, view) : null
}

export function hereAt(account: AccountSession, focused: string | null, fixedList?: ComposerList) {
  const at = addressOf(account)
  if (!at) return null
  const { place, main, thread, destination } = at
  const s = account.store.getState()
  const selected = s.selection
  const chooseList = (): ComposerList => {
    if (!thread) return 'main'
    if (focused) {
      if (thread.messages.some(r => r.id === focused)) return 'thread'
      if (main?.messages.some(r => r.id === focused)) return 'main'
    }
    if (main && selected?.scope === main.scope) return 'main'
    if (selected?.scope === thread.scope || thread.focus) return 'thread'
    return main?.focus ? 'main' : 'thread'
  }
  const kind = fixedList ?? chooseList()
  const list = kind === 'thread' ? thread : main
  const compose = featureAt(composer, place)
  const flags = featureAt(rows, place)
  if (isUnsupported(compose) || isUnsupported(flags)) return null
  const state = flags.at(kind).get()
  const target: PlaceTarget = list?.root
    ? destination.kind === 'peer'
      ? { ...destination, event: list.root, thread: true }
      : destination.kind === 'channel' || destination.kind === 'dm'
        ? { kind: 'thread', place: destination, root: Number(list.root) }
        : destination
    : destination
  const picked =
    list && selected?.scope === list.scope
      ? (list.messages.find(
          r => r.message.id === selected.anchor && isSelected(selected, r.message)
        ) ?? list.messages.findLast(r => isSelected(selected, r.message)))
      : null
  const scoped = focused
    ? list?.messages.find(m => m.id === focused)
    : (picked ?? list?.messages.find(m => m.id === list.focus))
  const missingFocus = !!focused && !scoped
  const gate = compose.at(kind).gate.get()
  const writing =
    !!list &&
    (!gate.first || gate.first.kind === 'guestWrite') &&
    gate.then === null &&
    (gate.until === null || gate.until <= account.time.now())
  return {
    place,
    target,
    kind,
    list,
    channel: at.channel,
    identity: place.kind === 'p2pRoom' || place.kind === 'p2pDm' ? place.app : null,
    key: placeLinkPath(target),
    scoped,
    missingFocus,
    writing,
    composer: compose.at(kind),
    guest: gate.first?.kind === 'guestWrite',
    flags: (r: HereRow) =>
      state.of(r.message, {
        timedOut: state.until !== null && state.until > account.time.now(),
        root: list?.root === r.id,
      }),
  }
}

export type HereAt = NonNullable<ReturnType<typeof hereAt>>

function hostedView(at: HereAt) {
  const target = at.target.kind === 'thread' ? at.target.place : at.target
  if (target.kind === 'channel' || target.kind === 'dm') return target
  throw new Error("You can't open this conversation")
}

export async function sendHere(
  at: HereAt,
  text: string,
  reply: HereRow | null,
  root: string | null
) {
  const { place } = at
  const account = place.account
  const body = outgoing(account.store.getState().linkPrefs, text)
  if (place.kind === 'p2pRoom' || place.kind === 'p2pDm') {
    const where = { room: place.room, ch: at.channel }
    const key = root ? threadKey({ ...where, root }) : chatKey(where)
    return place.app.p2pDm.post(key, body, { reply: reply?.id })
  }
  const view = hostedView(at)
  if (at.guest && view.kind === 'channel') {
    const sent = await postGuestMessage(
      account,
      view.server,
      view.channelId,
      text,
      reply?.message.id,
      root ? Number(root) : undefined
    )
    return String(sent.id)
  }
  const sent = await account.store
    .getState()
    .postText(view, root ? Number(root) : null, body, reply?.message ?? null)
  return String(sent.id)
}

export const jumpHere = (at: HereAt, id: string, root: string | null) => {
  const { place } = at
  const account = place.account
  const mark = account.lifetime.sessionMark()
  return async () => {
    if (account.mode !== 'shown' || account.lifetime.sessionMark() !== mark) return
    if (place.kind === 'p2pRoom' || place.kind === 'p2pDm') {
      if (account.identities.viewed() === place.app && place.app.isCurrent())
        await place.app.p2pOpenAt(place.room, at.channel, id)
    } else
      await account.store
        .getState()
        .openMessage(Number(id), 'push', hostedView(at), root ? Number(root) : null)
  }
}

export async function changeHere(
  at: HereAt,
  row: HereRow,
  what: 'edit' | 'pin' | 'react',
  value: string
) {
  const { place } = at
  const account = place.account
  if (place.kind === 'p2pRoom' || place.kind === 'p2pDm') {
    const dm = place.app.p2pDm
    if (what === 'edit') await dm.editText(at.composer.state.get().key!, row.id, value)
    else if (what === 'pin') await dm.pin(row.id, true, true)
    else await dm.react(row.id, value, true, true)
  } else {
    const state = account.store.getState()
    if (what === 'edit') await state.editText(row.message, value)
    else if (what === 'pin') await state.pinMessage(row.message.id, true)
    else await state.toggleReaction(row.message, value, true, true)
  }
}
