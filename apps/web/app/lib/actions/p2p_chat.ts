// The menus of P2P conversations, channels and threads: a message, a pin line, the call
// buttons' chevrons, an account badge and the rail's P2P tile.

import {
  ArrowRight,
  Copy,
  Download,
  Forward,
  MessagesSquare,
  Pin,
  RefreshCw,
  SquareCheck,
  X,
  type LucideIcon,
} from 'lucide-react'
import { identityScopeKey } from '../p2p/app/host'
import { chatKey } from '../p2p/app/store'
import { selectable } from '../selection'
import { pickingFor } from '../selection_store'
import { placeShareUrl } from '../message_links'
import { roomSwitches } from '../place/features'
import { openReport } from '../place/moderation'
import { publishIn } from '../place/following'
import { P2pDm, P2pRoom } from '../place/place'
import { pollAtTime, pollSnapshot, forwardedPoll } from '../p2p/polls'
import { peerPollOps } from '../place/polls'
import { pollClosed, votersShown } from '../polls'
import { fmtSize } from '../bytes'
import { P2P_IP_HINT, ROUTE_LABEL } from '../call_choice'
import type { AccountSession } from '../client/session'
import { sourceAccess, sourceForwards } from '../forward_viewing'
import {
  forwardSourceDefault,
  fwdSource,
  p2pSourceNames,
  type ForwardClip,
  type ForwardSource,
} from '../forward'
import { p2pPill } from '../forward_pill'

import { isEventId, readFwdSrc, type Attachment, type Fwd } from '../p2p/content'
import { displayName } from '../p2p/contacts'
import { messageActs, type P2pMessage } from '../p2p/dm'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { copyText } from '../clipboard'
import { displayHost, hostOf, manualRelays } from '../relays'
import { plainLine } from '../replies'
import { downloadName } from '../sniff'
import { maskOf } from '../store'
import type { Message } from '../types'
import { hidesIp } from './voice'
import type { Action, ActionCtx, ArgChoice } from './types'
import type { MessageAt } from './message_row'
import { markedLabelsOf } from './ctx'
import { identityActions } from './identity'
import { unnamed, notAName, p2pName } from '../names'
export const peerChat = identityActions(identity => {
  const seconds = (ms: number) => Math.floor(ms / 1000)

  // "Create thread" on a message without replies that we may answer, "View thread" once it has
  // some.
  // A message whose body isn't here ("Message unavailable") keeps its thread reachable; one from
  // the copy a server was transferred from has none here.
  const confirmDelete = (id: string, skip = false, acct = identity().owner) => {
    const run = () => void identity().p2pDm.remove(id)
    if (skip) return run()
    const server = !!identity().useP2p.getState().chat?.ch
    acct.store.getState().askConfirm({
      title: 'Delete Message',
      body: server
        ? 'Delete this message? It is removed here now, and on other members’ devices as they sync.'
        : 'Delete this message? It is removed here now, and on the other device the next time you are both online.',
      confirm: 'Delete',
      action: identity().inIdentity(run),
    })
  }

  const ownsSource = (account: AccountSession) => {
    const app = identity()
    return app.isCurrent() && account === app.owner && account.identities.get(app.localId) === app
  }

  const sourceOf = (room: string, ch?: string): ForwardSource => {
    const localId = identity().localId
    const slot = localId === 'main' ? {} : { identity: localId }
    return ch ? { kind: 'p2p', room, ch, ...slot } : { kind: 'direct', ...slot }
  }

  // Puts a message on the forward clipboard: Send in another conversation forwards it there (a
  // P2P one directly; an instance one after it says the text will be copied there).
  const clipForP2p = (
    p: P2pMessage,
    m: Message,
    author: string,
    draftKey: string,
    acct = identity().owner
  ) => {
    if (p.expiresAt !== undefined || m.expires_at != null || !ownsSource(acct)) return
    const [room, channel] = draftKey.split('#')[0].split('/')
    const path = isEventId(p.id)
      ? placeShareUrl('', { kind: 'peer', room, ch: channel || null, event: p.id })
      : null
    const clip: ForwardClip = {
      ...(path ? { path } : {}),
      id: 1 + Math.floor(Math.random() * 2 ** 40),
      author: p.fwd ? (m.forward?.author ?? null) : identity().p2pUser(p.sender, author),
      snippet: plainLine(p.fwd ? p.fwd.body : p.body),
      has_media: !!(p.att?.length || p.fwd?.att?.length),
      ...(m.poll ? { has_poll: true } : {}),
      created_at: p.fwd ? seconds(p.fwd.ts) : m.created_at,
      body: p.fwd ? p.fwd.body : p.body,
      p2p: true,
      source: sourceOf(room, channel),
      ...(isEventId(p.id) ? { ev: p.id } : {}),
      sent_ts: p.fwd ? p.fwd.ts : p.sentTs,
    }
    return clip
  }

  const copyForP2p = (
    p: P2pMessage,
    m: Message,
    author: string,
    draftKey: string,
    acct = identity().owner
  ) => {
    const clip = clipForP2p(p, m, author, draftKey, acct)
    if (!clip) return
    acct.store.getState().copyForwardClip(clip)
    return acct.store.getState().forwardClip === clip ? clip : undefined
  }

  // Forwards straight into a P2P conversation with a contact. `author`: the sender's own profile
  // name (profileName), never a display string. A forward of a forward keeps its author, time and
  // text, and names this message and its place as where it's from, by default.
  const forwardTo = async (
    ik: string,
    p: P2pMessage,
    author: string,
    acct: AccountSession,
    draftKey: string
  ) => {
    const [room, channel] = draftKey.split('#')[0].split('/')
    const source = sourceOf(room, channel)
    const allowed = () =>
      p.expiresAt === undefined &&
      ownsSource(acct) &&
      sourceForwards(acct.store.getState(), source, acct) &&
      sourceAccess(acct.store.getState(), source, undefined, acct) === 'open'
    if (!allowed()) return
    const target = await identity().p2pDm.ensureRoom(ik)
    if (!target || !allowed()) return
    const s = acct.store.getState()
    const show =
      forwardSourceDefault({ source }, { kind: 'p2p', room: target, ch: null }, s, s.settings) ??
      false
    const names =
      source.kind === 'p2p'
        ? p2pSourceNames(identity().useP2p.getState().servers[source.room], source.ch)
        : null
    const src = fwdSource(source, names, show)
    const poll = p.poll
      ? pollAtTime(p.poll, Math.floor(acct.time.now() / 1000))
      : forwardedPoll(p.fwd?.poll)
    const fwd: Fwd = {
      ...(poll ? { poll: pollSnapshot(poll) } : {}),
      ...(p.fwd
        ? {
            name: p.fwd.name,
            ts: p.fwd.ts,
            body: p.fwd.body,
            ...(p.fwd.att ? { att: p.fwd.att } : {}),
          }
        : {
            name: author,
            ts: p.sentTs,
            body: p.body,
            ...(p.att.length ? { att: p.att } : {}),
          }),
      ...(isEventId(p.id) ? { ev: p.id } : {}),
      ...(src ? { src } : {}),
    }
    if ((await identity().p2pDm.forward(target, fwd)) && allowed()) {
      const c = identity()
        .useP2p.getState()
        .contacts.find(x => x.ik === ik)
      const s = acct.store.getState()
      identity().p2pHost.toast('Forwarded to', c ? maskOf(s)(displayName(c)) : 'contact')
    }
  }

  const startDownload = (att: Attachment, acct = identity().owner) => {
    const run = () => void identity().p2pFiles.download(att)
    if (att.size <= identity().p2p.limits().files.bigFile) return run()
    acct.store.getState().askConfirm({
      title: 'Download a large file',
      body: `This file is ${fmtSize(att.size)}. It is stored on this device and shared with others in this conversation.`,
      confirm: 'Download',
      action: identity().inIdentity(run),
    })
  }

  // What a message's attachment row offers now: save what is here, download what isn't, or cancel
  // a download.
  interface FileRow {
    h: string
    name: string
    verb: string
    icon: LucideIcon
    disabled: boolean
    run(): void
  }

  const fileRow = (att: Attachment, canFetch: boolean, acct = identity().owner): FileRow => {
    const v = identity().useP2p.getState().files[att.h]
    const name = maskOf(acct.store.getState(), false, true)(downloadName(att.name))
    if (v?.state === 'done')
      return {
        h: att.h,
        name,
        verb: 'Save',
        icon: Download,
        disabled: false,
        run: () => void identity().p2pFiles.save(att),
      }
    const busy = v?.state === 'downloading'
    return {
      h: att.h,
      name,
      verb: busy ? 'Cancel download' : 'Download',
      icon: busy ? X : Download,
      disabled: !busy && (!canFetch || !v || v.holders === 0),
      run: () => (busy ? void identity().p2pFiles.cancel(att.h) : startDownload(att, acct)),
    }
  }

  const COPY = 'copy'

  const rowOf = ({ target }: ActionCtx) => (target.kind === 'p2p_message' ? target : null)

  // The key the selection of a list goes by, from the key its drafts go by.
  const listScope = (draftKey: string) => identityScopeKey(identity().localId, `p2p:${draftKey}`)

  const filesOf = (ctx: ActionCtx) => {
    const t = rowOf(ctx)
    return t
      ? (t.p.fwd?.att ?? t.p.att).map(att => fileRow(att, t.row.canFetch === true, ctx.acct))
      : []
  }

  const oneFile = (ctx: ActionCtx) => {
    const files = filesOf(ctx)
    return files.length === 1 ? files[0] : null
  }

  // Where a forwarded copy's original is, as this identity holds it.
  const originOf = (ctx: ActionCtx) => {
    const t = rowOf(ctx)
    if (!t?.p.fwd) return null
    const f = readFwdSrc(t.p.fwd)
    const at = f.ev ? identity().eventPlace(f.ev) : null
    const pill = p2pPill(f, at, identity().useP2p.getState().servers)
    return at && f.ev ? { ev: f.ev, at, pill } : null
  }

  const forwardChoices = (ctx: ActionCtx): ArgChoice[] => {
    const t = rowOf(ctx)
    if (!t) return []
    const say = markedLabelsOf(ctx)
    return [
      ...identity()
        .useP2p.getState()
        .contacts.filter(c => c.state === 'mutual' && c.ik !== t.chat.forwardSkip)
        .map(c => ({ value: c.ik, label: say(p2pName(displayName(c))), name: true })),
      { value: COPY, label: unnamed('Copy for forwarding'), icon: Copy },
    ]
  }

  const pinLineOf = ({ target }: ActionCtx) => (target.kind === 'p2p_pin_line' ? target : null)

  const onMessage = { scope: 'p2p', targets: ['p2p_message'] } as const

  // A server message by someone else, which a member may report to the room's moderators.
  const reportsIn = (ctx: ActionCtx) => {
    const t = rowOf(ctx)
    const st = identity().useP2p.getState()
    const chat = st.chat
    if (!t || !chat?.ch || st.servers[chat.room]?.me !== 'join' || t.p.sender === st.me) return null
    return { room: chat.room, ch: chat.ch, id: t.p.id }
  }
  // A guest's message in a room where we may pause guests (Timeout members).
  const guestIn = (ctx: ActionCtx) => {
    const t = rowOf(ctx)
    const room = t?.chat.place?.room
    const v = room ? identity().useP2p.getState().servers[room] : undefined
    if (!t?.p.guest || !room || !v || v.me !== 'join' || !viewCan(v, P.TimeoutMembers)) return null
    return { room, g: t.p.guest }
  }
  const onPinLine = { scope: 'p2p', targets: ['p2p_pin_line'] } as const

  const pollOf = (ctx: ActionCtx) => {
    const t = rowOf(ctx)
    if (!t?.p.poll || !ownsSource(ctx.acct)) return null
    const [base, thread] = t.chat.draftKey.split('#')
    const [room, ch] = base.split('/')
    const list = thread ? 'thread' : 'main'
    const place = ch ? P2pRoom.open(identity(), room, list) : P2pDm.open(identity(), room, list)
    const ops = peerPollOps(place, t.m, t.p.id)
    return { ops, m: t.m, poll: ops.at(Math.floor(ctx.acct.time.now() / 1000)) }
  }
  // The row of a P2P message for the menu both sides share.
  const rowAt = (ctx: ActionCtx): MessageAt | null => {
    const t = rowOf(ctx)
    if (!t) return null
    const app = identity()
    const { p, m, row, chat } = t
    const origin = originOf(ctx)
    const source = chat.place
    const reports = reportsIn(ctx)
    const guest = guestIn(ctx)
    const at = pollOf(ctx)
    const poll = at?.poll
    const toastWhy = (why: string | null | undefined) => {
      if (why) app.p2pHost.toast(why)
    }
    const picking = pickingFor(ctx.acct, listScope(chat.draftKey))
    return {
      m,
      row,
      id: p.id,
      text: messageActs(p, false, false).copy ? (p.fwd ? p.fwd.body : p.body) : null,
      copies: true,
      pinned: p.pinned !== null,
      published: p.publishedAt !== undefined,
      reply: () => app.p2pDm.startReply(chat.draftKey, p.id),
      edit: () => app.p2pDm.startEdit(chat.draftKey, p.id),
      setPreviewsHidden: hidden => void app.p2pDm.setPreviewsHidden(p.id, hidden),
      openOriginal:
        origin && (origin.pill.kind === 'open' || (origin.pill.kind === 'dm' && origin.pill.open))
          ? () => void app.p2pOpenAt(origin.at.room, origin.at.ch, origin.ev)
          : null,
      openSource:
        origin?.pill.kind === 'open' ? () => void app.p2pServer.open(origin.at.room) : null,
      thread: () => void app.p2pThread.open(p.id),
      publish: source?.ch
        ? on => publishIn(P2pRoom.open(app, source.room), source.ch as string, p.id, on)
        : null,
      markUnread:
        !p.thread && !p.system && !p.pending && !p.failed && !p.unavailable
          ? () => void app.p2pDm.markUnread(p.id)
          : null,
      pin: on => void app.p2pDm.pin(p.id, on),
      select:
        !ctx.s.guest && picking.key(m) !== null && selectable(m, picking.canDelete(m))
          ? () => ctx.acct.store.getState().startSelection(listScope(chat.draftKey), m)
          : null,
      remove: () => confirmDelete(p.id, undefined, ctx.acct),
      report: reports
        ? () =>
            openReport(P2pRoom.open(app, reports.room), {
              kind: 'message',
              id: reports.id,
              channel: reports.ch,
            })
        : null,
      pauseGuest: guest
        ? () => void app.p2pServer.pauseGuest(guest.room, guest.g).then(toastWhy)
        : null,
      poll: {
        voters:
          at && votersShown(poll)
            ? () =>
                ctx.acct.store
                  .getState()
                  .openDialog({ kind: 'poll_voters', message: at.m, source: at.ops })
            : null,
        close:
          at && poll && at.ops.manage.get() && !pollClosed(poll)
            ? () => void at.ops.setOpen(false).then(toastWhy)
            : null,
        reopen:
          at && poll && at.ops.manage.get() && pollClosed(poll) && at.ops.reopen.get()
            ? () => void at.ops.setOpen(true).then(toastWhy)
            : null,
      },
    }
  }

  const messageActions: Action[] = [
    {
      // Forwarding names a contact to send to, or copies for a later Send.
      id: 'p2p_message_forward',
      title: 'Forward',
      icon: Forward,
      ...onMessage,
      order: 120,
      args: [{ kind: 'choice', name: 'to', prompt: 'Forward to', choices: forwardChoices }],
      available: ctx => !!rowOf(ctx)?.row.canForward,
      run: (ctx, { to }) => {
        const t = rowOf(ctx)
        if (!t) return
        const author = t.chat.ownName(t.p.sender)
        if (to === COPY) copyForP2p(t.p, t.m, author, t.chat.draftKey, ctx.acct)
        else if ((t.p.fwd?.att ?? t.p.att).length) {
          const clip = copyForP2p(t.p, t.m, author, t.chat.draftKey, ctx.acct)
          if (!clip) return
          identity().p2p.openHome()
          void identity().p2pDm.openDm(
            to,
            'home',
            () => ctx.acct.store.getState().forwardClip === clip
          )
        } else void forwardTo(to, t.p, author, ctx.acct, t.chat.draftKey)
      },
    },
    {
      // One attachment: "Save attachment", "Download attachment" or "Cancel download attachment".
      id: 'p2p_message_file',
      title: 'Attachment',
      label: ctx => notAName(`${oneFile(ctx)?.verb ?? 'Download'} attachment`),
      subtitle: ctx => oneFile(ctx)?.name,
      icon: Download,
      iconFor: ctx => oneFile(ctx)?.icon ?? Download,
      ...onMessage,
      order: 600,
      disabled: ctx => oneFile(ctx)?.disabled ?? true,
      available: ctx => oneFile(ctx) !== null,
      run: ctx => {
        const f = oneFile(ctx)
        if (f && !f.disabled) f.run()
      },
    },
    {
      id: 'p2p_message_files',
      title: 'Attachments',
      icon: Download,
      ...onMessage,
      order: 600,
      args: [
        {
          kind: 'choice',
          name: 'file',
          prompt: 'Attachment',
          choices: ctx =>
            filesOf(ctx).map(f => ({
              value: f.h,
              label: notAName(f.name),
              subtitle: f.verb,
              icon: f.icon,
              disabled: f.disabled,
            })),
        },
      ],
      disabled: ctx => filesOf(ctx).every(f => f.disabled),
      available: ctx => filesOf(ctx).length > 1,
      run: (ctx, { file }) => {
        const f = filesOf(ctx).find(x => x.h === file)
        if (f && !f.disabled) f.run()
      },
    },
  ]

  const pinLineActions: Action[] = [
    {
      id: 'p2p_pin_jump',
      title: 'Jump to Message',
      icon: ArrowRight,
      ...onPinLine,
      order: 100,
      available: ctx => !!pinLineOf(ctx)?.p.system?.target,
      run: ctx => {
        const target = pinLineOf(ctx)?.p.system?.target
        if (target) void identity().p2pDm.jumpTo(target)
      },
    },
    {
      id: 'p2p_pin_list',
      title: 'Pinned Messages',
      icon: Pin,
      ...onPinLine,
      order: 110,
      available: ctx => pinLineOf(ctx) !== null,
      run: () => void identity().p2pDm.openPins(),
    },
  ]

  const callOf = ({ target, s }: ActionCtx) =>
    target.kind === 'p2p_call' && (!target.video || roomSwitches(null, s.settings).part('video'))
      ? target
      : null

  const onCall = { scope: 'p2p', targets: ['p2p_call'] } as const

  // A call with a contact is always direct; a relay of the user's own serves this call only.
  const callActions: Action[] = [
    {
      id: 'p2p_call_direct',
      title: 'Call direct (P2P)',
      label: () => notAName(ROUTE_LABEL.p2p),
      ...onCall,
      order: 100,
      radio: true,
      wrap: true,
      subtitle: ({ s }) => (hidesIp(s) ? undefined : P2P_IP_HINT),
      checked: () => true,
      available: ctx => callOf(ctx) !== null,
      run: ctx => {
        const t = callOf(ctx)
        if (t) void identity().p2pCall.start(t.peer, t.video)
      },
    },
    {
      id: 'p2p_call_relay',
      title: 'Call direct through a relay',
      ...onCall,
      order: 120,
      available: ctx => callOf(ctx) !== null,
      expand: ({ s }) =>
        manualRelays(s.relayPrefs).map(r => ({
          key: r.url,
          label: notAName(`Direct through ${displayHost(hostOf(r.url) ?? r.url)}`),
          wrap: true,
          args: { relay: r.url },
        })),
      run: (ctx, { relay }) => {
        const t = callOf(ctx)
        if (t && relay) void identity().p2pCall.start(t.peer, t.video, relay)
      },
    },
  ]

  const badgeOf = ({ target }: ActionCtx) => (target.kind === 'p2p_badge' ? target : null)

  const onBadge = { scope: 'p2p', targets: ['p2p_badge'] } as const

  const badgeActions: Action[] = [
    {
      id: 'p2p_badge_recheck',
      title: 'Check again',
      icon: RefreshCw,
      ...onBadge,
      order: 100,
      available: ctx => !!badgeOf(ctx)?.stale,
      run: ctx => {
        const t = badgeOf(ctx)
        if (t) identity().p2pBadge.recheck(t.ik)
      },
    },
    {
      id: 'p2p_badge_copy',
      title: 'Copy account',
      icon: Copy,
      ...onBadge,
      order: 110,
      available: ctx => {
        const t = badgeOf(ctx)
        return !!t && !t.stale && !!t.sub
      },
      run: ctx => {
        const sub = badgeOf(ctx)?.sub
        if (sub) void copyText(sub)
      },
    },
  ]

  // The palette's Threads list of the open P2P conversation or server channel.
  const placeActions: Action[] = [
    {
      id: 'p2p_select',
      title: 'Select messages',
      icon: SquareCheck,
      scope: 'p2p',
      keywords: ['bulk', 'delete', 'export'],
      available: ({ s }) => {
        const st = identity().useP2p.getState()
        return !!st.chat && !s.guest && s.selection === null
      },
      run: ({ acct }) => {
        const chat = identity().useP2p.getState().chat
        if (chat) acct.store.getState().startSelection(listScope(chatKey(chat)))
      },
    },
    {
      id: 'p2p_threads',
      title: 'Show threads',
      icon: MessagesSquare,
      scope: 'p2p',
      keywords: ['thread', 'replies'],
      available: () => {
        const st = identity().useP2p.getState()
        return !!st.chat && (st.server !== null ? !!st.chat.ch : st.home)
      },
      run: () => identity().p2pDm.openThreads(),
    },
  ]

  const p2pChatActions: Action[] = [
    ...messageActions,
    ...pinLineActions,
    ...callActions,
    ...badgeActions,
    ...placeActions,
  ]

  return {
    actions: p2pChatActions,
    confirmDelete,
    copyForP2p,
    clipForP2p,
    forwardTo,
    startDownload,
    rowAt,
  }
})
export const p2pChatActions = peerChat.actions
