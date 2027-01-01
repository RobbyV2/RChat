import { reportBlock } from '../policy'
import { SNIPPETS_ENABLED } from '../personal/availability'
import { snippetWriter } from '../personal/requests'
import { featureAt, isUnsupported } from '../place/feature'
import { following } from '../place/following'
import { errorText } from '../slices/ctx'
// A message's menu in the message list and the thread panel, and the menus of its embeds, of
// timestamps in its text, and of inbox rows. The author's rows are the member actions.

import { ask, sendTo } from '../asks'
import {
  Archive,
  AtSign,
  FolderInput,
  ListFilter,
  ShieldAlert,
  Star,
  Check,
  Clock,
  Copy,
  Download,
  ExternalLink,
  EyeOff,
  Flag,
  Forward,
  Hash,
  Link,
  Link2,
  Lock,
  LockOpen,
  Mail,
  Megaphone,
  MessageSquareText,
  Pencil,
  Pin,
  PinOff,
  Reply,
  Server,
  SquareCheckBig,
  Trash2,
  Users,
} from 'lucide-react'
import { previewAction } from '../embed_links'
import { isGuestName } from '../guest_voice'
import { locatedNow } from '../forward_locate'
import { hostedPill } from '../forward_pill'
import { messageLinkUrl } from '../message_links'
import { copyLinkedAddress, copyPlaceLink, copyTarget } from './place_links'
import { openMessageLink } from '../link_open'
import { copyText } from '../clipboard'
import { pollClosed, votersShown } from '../polls'
import { managesPoll, pollOpenHere } from '../polls_store'
import { pollAtTime } from '../p2p/polls'
import { sealedPollOps } from '../place/polls'
import { maskOf, maskOutsideCode } from '../profanity'
import { sealedPollOf, sealedTextOf, sealedTimerOf } from '../slices/e2ee'
export { managesPoll } from '../polls_store'
import { lastingMessage, selectable } from '../selection'
import { canDeleteIn } from '../selection_store'
import { messageServer, myPerms } from '../store'
import { isNotice } from '../system_messages'
import { messageStampToken } from '../timestamps'
import { Perm, hasPerm, type Message } from '../types'
import { automationIdOf, isWebhookMessage, webhookIdOf } from '../webhooks'
import { editAutomation } from '../place/automations'
import { messageFlags } from '../place/rows'
import { publishIn } from '../place/following'
import { openReport } from '../place/moderation'
import { HostedDm, HostedServer, P2pRoom } from '../place/place'
import type { ReportPlace } from '../place/reports'
import { signedIn } from './global'
import type { Action, ActionCtx } from './types'
import type { MessageAt } from './message_row'
import { peerChat } from './p2p_chat'
import { ops } from '../api/gen'
import { notAName, unnamed } from '../names'

// The author, or in a channel someone with Manage messages, may close and reopen. Nobody while
// timed out in the poll's server.
// The message a menu is on, with its list.
const onMessage = (ctx: ActionCtx) => {
  const t = ctx.target
  return t.kind === 'message' ? { m: t.message, list: t.list } : null
}

// In the thread panel; `root`: its root.
const threadRow = (ctx: ActionCtx) => {
  const at = onMessage(ctx)
  return at && at.list.startsWith('t') ? { root: at.m.id === Number(at.list.slice(1)) } : null
}

const nowSec = (ctx: ActionCtx) => Math.floor(ctx.acct.time.now() / 1000)

// What the message's row may do.
const flags = (ctx: ActionCtx) => {
  const at = onMessage(ctx)
  return at && messageFlags(ctx.s, at.m, at.list)
}

// Signed-out readers copy anything; signed-in ones copy only the id of a notice.
export const copiesAll = (ctx: ActionCtx) => {
  const at = onMessage(ctx)
  return !!at && (!ctx.s.me || !isNotice(at.m))
}

const linkOf = (ctx: ActionCtx, m: Message) =>
  messageLinkUrl(m, messageServer(ctx.s, m), ctx.acct.shareOrigin)

// Where a forwarded copy's original is, as the viewer's lookup answered.
const originOf = (ctx: ActionCtx) => {
  const at = onMessage(ctx)
  const fwd = at?.m.forward
  if (!at || !fwd) return null
  return hostedPill(ctx.s, at.m, locatedNow(ctx.acct, fwd.source_id))
}

// Runs `f` on the target message and its list.
const withMessage = (f: (m: Message, list: string, ctx: ActionCtx) => void) => (ctx: ActionCtx) => {
  const at = onMessage(ctx)
  if (at) f(at.m, at.list, ctx)
}

const message = { scope: 'message', targets: ['message'] } as const

// Where someone else's message may be reported from by a signed-in account: its server, or its
// DM (to the instance), an encrypted one once it opened on this device.
const reportPlace = (ctx: ActionCtx, m: Message): ReportPlace | null => {
  const { s } = ctx
  if (!s.me || s.guest || isNotice(m) || isWebhookMessage(m) || m.author.username === s.me.username)
    return null
  const server = messageServer(s, m)
  if (server && m.channel_id !== null)
    return s.settings.server_reports || reportBlock(s, 'server_reports')
      ? HostedServer.open(ctx.acct, server)
      : null
  if (m.dm_id === null || (!s.settings.instance_reports && !reportBlock(s, 'instance_reports')))
    return null
  if (m.e2ee && s.e2ee.shown[m.id]?.kind !== 'ok') return null
  return HostedDm.open(ctx.acct, m.dm_id)
}

// A hosted message's row for the menu both sides share.
const hostedAt = (ctx: ActionCtx): MessageAt | null => {
  const at = onMessage(ctx)
  if (!at) return null
  const { s, acct } = ctx
  const { m, list } = at
  const store = () => acct.store.getState()
  const row = messageFlags(s, m, list)
  const notice = isNotice(m)
  const pill = originOf(ctx)
  const server = messageServer(s, m)
  const sealed = m.e2ee ? sealedPollOf(s, m) : undefined
  const sealedNow = sealed ? pollAtTime(sealed, nowSec(ctx)) : undefined
  const text = (m.e2ee ? sealedTextOf(s, m) : m.content) ?? ''
  const report = reportPlace(ctx, m)
  const automation = !m.forward && !m.follow && automationIdOf(m.author.username)
  const guest =
    signedIn(s) &&
    isGuestName(m.author.username) &&
    server !== null &&
    hasPerm(myPerms(s, server), Perm.TimeoutMembers)
  const failed = acct.lifetime.inSession((e: Error) => store().setError(e.message))
  return {
    m,
    row,
    id: String(m.id),
    text: copiesAll(ctx) && text.trim() ? text : null,
    copies: copiesAll(ctx),
    pinned: !!m.pinned_at,
    published: m.published_at != null,
    reply: () => store().startReply(list, m),
    edit: () => store().startEdit(list, m),
    editAutomation:
      server && automation ? editAutomation(HostedServer.open(acct, server), automation) : null,
    setPreviewsHidden: hidden => void store().setPreviewsHidden(m.id, hidden),
    openOriginal:
      pill?.kind === 'open' || (pill?.kind === 'dm' && pill.open)
        ? () => void store().openForward(m)
        : null,
    openSource: pill?.kind === 'open' ? () => void store().openServer(pill.server.key) : null,
    thread: () => void store().openThread(m),
    publish:
      server !== null && m.channel_id !== null
        ? on => publishIn(HostedServer.open(acct, server), String(m.channel_id), String(m.id), on)
        : null,
    markUnread:
      !!s.me && !s.guest && !m.thread_root_id && /^[cd]\d+$/.test(list) && !notice
        ? () => store().markUnread(list, m)
        : null,
    pin: on => void (on ? store().pinMessage(m.id) : store().unpinMessage(m.id)),
    select:
      signedIn(s) &&
      !threadRow(ctx)?.root &&
      selectable(m, message => canDeleteIn(s, list, message))
        ? () => store().startSelection(list, m)
        : null,
    remove: () => acct.store.menu.confirmDeleteMessage(m.id),
    report: report
      ? () =>
          openReport(report, {
            kind: 'message',
            id: String(m.id),
            channel: String(m.channel_id ?? m.dm_id),
          })
      : null,
    pauseGuest: guest
      ? () => void sendTo(acct, ask.call(ops.pause, { path: { id: m.id } })).catch(failed)
      : null,
    poll: {
      voters:
        (sealedNow ? votersShown(sealedNow) : m.kind === 'poll' && votersShown(m.poll)) &&
        (!!s.me || !!threadRow(ctx))
          ? () =>
              store().openDialog({
                kind: 'poll_voters',
                message: sealed ? { ...m, kind: 'poll', poll: sealed.poll } : m,
                ...(sealed ? { source: sealedPollOps(acct, m) } : {}),
              })
          : null,
      close: (
        sealedNow
          ? m.author.username === s.me?.username &&
            s.e2ee.device?.state === 'active' &&
            !sealedNow.closed
          : !!m.poll && managesPoll(s, m) && !pollClosed(m.poll)
      )
        ? () => {
            if (!m.e2ee) return void store().closePoll(m.id)
            void store()
              .e2eeAnnotate(m, { kind: 'poll_close' })
              .catch((e: unknown) => store().setError(errorText(e)))
          }
        : null,
      reopen:
        !!m.poll && managesPoll(s, m) && pollClosed(m.poll) && pollOpenHere(s, m)
          ? () => void store().reopenPoll(m.id)
          : null,
    },
  }
}

// The row a message's menu is on, hosted or P2P.
const rowAt = (ctx: ActionCtx): MessageAt | null =>
  ctx.target.kind === 'p2p_message' && ctx.identity
    ? peerChat.forIdentity(ctx.identity).rowAt(ctx)
    : hostedAt(ctx)

// A message's row or a P2P pin line: what its id and timestamp rows copy.
const shownAt = (ctx: ActionCtx) => {
  const t = ctx.target
  if (t.kind === 'p2p_pin_line') return { id: t.p.id, at: t.m.created_at, copies: true }
  const at = rowAt(ctx)
  return at && { id: at.id, at: at.m.created_at, copies: at.copies }
}

const onRow = { scope: 'message', targets: ['message', 'p2p_message'] } as const
const onShown = { scope: 'message', targets: ['message', 'p2p_message', 'p2p_pin_line'] } as const

// One row of the menu: there while `pick` gives what it runs.
const rowAction = (
  head: Omit<Action, 'available' | 'run' | 'scope' | 'targets'>,
  pick: (at: MessageAt) => (() => void) | null | false | undefined
): Action => ({
  ...onRow,
  ...head,
  available: ctx => {
    const at = rowAt(ctx)
    return !!at && !!pick(at)
  },
  run: ctx => {
    const at = rowAt(ctx)
    const run = at && pick(at)
    if (run) run()
  },
})

const sharedRows: Action[] = [
  {
    id: 'message_pause_guest',
    title: 'Pause guest posting',
    icon: Clock,
    ...onRow,
    order: 290,
    danger: true,
    args: [
      {
        kind: 'confirm',
        title: 'Pause guest posting?',
        body: () =>
          'Stops this guest and new guest sessions from their address from posting here for 10 minutes.',
        confirm: 'Pause posting',
      },
    ],
    available: ctx => !!rowAt(ctx)?.pauseGuest,
    run: ctx => rowAt(ctx)?.pauseGuest?.(),
  },
  rowAction(
    {
      id: 'message_edit',
      title: 'Edit Message',
      label: ctx => unnamed(rowAt(ctx)?.row.canEditAlt ? 'Edit Image Description' : 'Edit Message'),
      icon: Pencil,
      order: 100,
    },
    at => (at.row.canEdit || !!at.row.canEditAlt) && at.edit
  ),
  rowAction(
    { id: 'message_edit_automation', title: 'Edit automation', icon: Pencil, order: 102 },
    at => at.editAutomation
  ),
  rowAction(
    {
      id: 'message_previews',
      title: 'Remove Embeds',
      label: ctx => unnamed(rowAt(ctx)?.m.embeds_hidden ? 'Show Embeds' : 'Remove Embeds'),
      icon: EyeOff,
      order: 105,
    },
    at =>
      !!previewAction(at.m, !!at.row.canTrim, at.row.canRestorePreviews ?? at.row.canEdit) &&
      (() => at.setPreviewsHidden(!at.m.embeds_hidden))
  ),
  rowAction(
    { id: 'message_reply', title: 'Reply', icon: Reply, order: 110 },
    at => at.row.canReply && at.reply
  ),
  rowAction(
    {
      id: 'message_open_original',
      title: 'Open original message',
      icon: ExternalLink,
      order: 125,
    },
    at => at.openOriginal
  ),
  rowAction(
    { id: 'message_open_source_server', title: 'Open server', icon: Server, order: 126 },
    at => at.openSource
  ),
  rowAction(
    {
      id: 'message_thread',
      title: 'Reply in thread',
      label: ctx => notAName(rowAt(ctx)?.row.thread ?? 'Reply in thread'),
      icon: MessageSquareText,
      order: 130,
    },
    at => !!at.row.thread && at.thread
  ),
  ...[true, false].map(on =>
    rowAction(
      {
        id: on ? 'message_publish' : 'message_unpublish',
        title: on ? 'Publish' : 'Unpublish',
        icon: Megaphone,
        order: 135,
      },
      at => {
        const { publish } = at
        return !!at.row.canPublish && !at.published === on && !!publish && (() => publish(on))
      }
    )
  ),
  rowAction(
    { id: 'message_mark_unread', title: 'Mark Unread', icon: Mail, order: 290 },
    at => at.markUnread
  ),
  rowAction(
    { id: 'message_pin', title: 'Pin Message', icon: Pin, order: 300 },
    at => at.row.canPin && !at.pinned && (() => at.pin(true))
  ),
  rowAction(
    { id: 'message_unpin', title: 'Unpin Message', icon: PinOff, order: 300 },
    at => at.row.canPin && at.pinned && (() => at.pin(false))
  ),
  rowAction(
    { id: 'poll_voters', title: 'View Votes', icon: Users, order: 310 },
    at => at.poll.voters
  ),
  rowAction({ id: 'poll_close', title: 'Close Poll', icon: Lock, order: 320 }, at => at.poll.close),
  rowAction(
    { id: 'poll_reopen', title: 'Reopen Poll', icon: LockOpen, order: 320 },
    at => at.poll.reopen
  ),
  rowAction(
    { id: 'message_select', title: 'Select Message', icon: SquareCheckBig, order: 500 },
    at => at.select
  ),
  rowAction(
    {
      id: 'message_delete',
      title: 'Delete Message',
      icon: Trash2,
      danger: true,
      order: 510,
      orderFor: ctx => (ctx.message && isNotice(ctx.message) ? 495 : 510),
    },
    at => at.row.canDelete && at.remove
  ),
  rowAction(
    {
      id: 'message_report',
      title: 'Report Message',
      icon: Flag,
      order: 520,
      unavailable: ({ s, target }) =>
        target.kind === 'message'
          ? reportBlock(s, target.message.dm_id === null ? 'server_reports' : 'instance_reports')
          : null,
    },
    at => at.report
  ),
  rowAction({ id: 'message_copy_text', title: 'Copy Text', icon: Copy, order: 900 }, at => {
    const { text } = at
    return text !== null && (() => void copyText(text))
  }),
  {
    id: 'message_copy_timestamp',
    title: 'Copy Timestamp',
    icon: Clock,
    ...onShown,
    order: 920,
    available: ctx => !!shownAt(ctx)?.copies,
    run: ctx => {
      const at = shownAt(ctx)
      if (at) void copyText(messageStampToken(at.at))
    },
  },
  {
    id: 'message_copy_id',
    title: 'Copy Message ID',
    icon: Hash,
    ...onShown,
    order: 930,
    available: ctx => shownAt(ctx) !== null,
    run: ctx => {
      const at = shownAt(ctx)
      if (at) void copyText(at.id)
    },
  },
]

function followed(ctx: ActionCtx) {
  const t = ctx.target
  if (t.kind === 'p2p_message' && t.p.follow && t.chat.place?.ch && ctx.identity) {
    return {
      place: P2pRoom.open(ctx.identity, t.chat.place.room),
      ch: t.chat.place.ch,
      id: t.p.follow.id,
      name: t.p.follow.channelName,
    }
  }
  const m = t.kind === 'message' ? t.message : ctx.message
  const server = m ? messageServer(ctx.s, m) : null
  return m?.follow?.follow_id && m.channel_id && server
    ? {
        place: HostedServer.open(ctx.acct, server),
        ch: String(m.channel_id),
        id: String(m.follow.follow_id),
        name: m.follow.channel,
      }
    : null
}
const unfollowSource: Action = {
  id: 'message_unfollow_source',
  ...onRow,
  title: 'Unfollow source channel',
  icon: Trash2,
  available: ctx => {
    const at = followed(ctx)
    if (!at) return false
    const feature = featureAt(following, at.place)
    return !isUnsupported(feature) && feature.canManage(at.ch)
  },
  run: ctx => {
    const at = followed(ctx)
    if (!at) return
    const f = featureAt(following, at.place)
    if (isUnsupported(f) || !f.canManage(at.ch)) return
    ctx.acct.store.getState().askConfirm({
      title: 'Unfollow #' + at.name + '?',
      body: 'Copies already here stay. New posts stop arriving.',
      confirm: 'Remove follow',
      action: () =>
        void f.remove(at.id).catch(e => ctx.acct.store.getState().showToast(errorText(e))),
    })
  },
}

const snippetSource = (ctx: ActionCtx) => {
  const { s, target, acct } = ctx
  if (!signedIn(s) || s.streamer || target.kind !== 'message') return null
  const m = s.messages[target.list]?.find(row => row.id === target.message.id)
  if (!m || m.kind !== 'user' || !lastingMessage(m) || m.forward || m.follow) return null
  if (m.channel_id !== null && s.staffOpen.includes(m.channel_id)) return null
  const opened = m.e2ee ? s.e2ee.shown[m.id] : null
  if (
    m.e2ee &&
    (s.e2ee.device?.state !== 'active' ||
      s.e2ee.device.shared ||
      opened?.kind !== 'ok' ||
      opened.mismatch ||
      opened.fwd ||
      sealedTimerOf(s, m))
  )
    return null
  const writer = snippetWriter(acct, null)
  if (!writer) return null
  const text = m.e2ee ? sealedTextOf(s, m) : m.content
  if (!text?.trim()) return null
  return { text, writer }
}

const saveSnippet: Action = {
  id: 'message_snippet',
  title: 'Save as snippet',
  icon: Pencil,
  ...message,
  order: 895,
  available: ctx => snippetSource(ctx) !== null,
  run: ctx => {
    const source = snippetSource(ctx)
    if (source) source.writer.open(maskOutsideCode(source.text, maskOf(ctx.s)))
  },
}

export const messageActions: Action[] = [
  ...(SNIPPETS_ENABLED ? [saveSnippet] : []),
  unfollowSource,

  ...sharedRows,
  {
    id: 'message_forward',
    title: 'Forward',
    icon: Forward,
    ...message,
    order: 120,
    available: ctx => !!flags(ctx)?.canForward,
    run: withMessage((m, _list, ctx) => ctx.acct.store.getState().copyForward(m)),
  },
  {
    id: 'message_copy_link',
    title: 'Copy Message Link',
    icon: Link,
    ...onRow,
    order: 910,
    available: ctx =>
      ctx.target.kind === 'p2p_message'
        ? copyTarget(ctx, 'peer_message') !== null
        : copiesAll(ctx) && !!ctx.message && linkOf(ctx, ctx.message) !== null,
    run: ctx => {
      if (ctx.target.kind === 'p2p_message') {
        const place = copyTarget(ctx, 'peer_message')
        if (place) void copyPlaceLink(ctx, place)
        return
      }
      const at = onMessage(ctx)
      const link = at && linkOf(ctx, at.m)
      if (link) void copyLinkedAddress(ctx, link)
    },
  },
  {
    id: 'message_copy_webhook_id',
    title: 'Copy Webhook ID',
    icon: AtSign,
    ...message,
    order: 940,
    available: ctx =>
      copiesAll(ctx) &&
      !!ctx.message &&
      isWebhookMessage(ctx.message) &&
      webhookIdOf(ctx.message.author.username) !== null,
    run: withMessage(m => void copyText(String(webhookIdOf(m.author.username) ?? ''))),
  },
]

const onEmbed = (ctx: ActionCtx) => {
  const t = ctx.target
  return t.kind === 'embed' && ctx.list !== null && messageFlags(ctx.s, t.message, ctx.list).canTrim
    ? t
    : null
}

const embed = { scope: 'message', targets: ['embed'] } as const

export const embedActions: Action[] = [
  {
    id: 'embed_remove',
    title: 'Remove embed',
    danger: true,
    ...embed,
    order: 100,
    available: ctx => onEmbed(ctx) !== null,
    run: ctx => {
      const t = onEmbed(ctx)
      if (t) void ctx.acct.store.getState().deleteEmbed(t.message.id, t.ord, false)
    },
  },
  {
    id: 'embed_remove_banner',
    title: 'Remove banner',
    danger: true,
    ...embed,
    order: 110,
    available: ctx => !!onEmbed(ctx)?.banner,
    run: ctx => {
      const t = onEmbed(ctx)
      if (t) void ctx.acct.store.getState().deleteEmbed(t.message.id, t.ord, true)
    },
  },
  {
    id: 'embed_copy_link',
    title: 'Copy Link',
    label: ({ target }) => {
      const card =
        target.kind === 'embed' ? target.message.embeds.find(e => e.ord === target.ord) : null
      if (card?.video) return unnamed(card.video.looping ? 'Copy GIF Link' : 'Copy Video Link')
      return unnamed(
        card?.media_kind === 'gif'
          ? 'Copy GIF Link'
          : card?.media_kind === 'image'
            ? 'Copy Image Link'
            : 'Copy Link'
      )
    },
    icon: Link2,
    ...embed,
    order: 10,
    available: ({ target }) => target.kind === 'embed',
    run: ({ target, acct }) => {
      if (target.kind !== 'embed') return
      const url = target.message.embeds.find(e => e.ord === target.ord)?.url
      if (url) void copyText(url, 'Copied', acct)
    },
  },
  {
    id: 'embed_download',
    title: 'Download',
    icon: Download,
    ...embed,
    order: 30,
    available: ({ target }) => target.kind === 'embed' && !!target.download,
    run: ({ target }) => {
      if (target.kind === 'embed') target.download?.()
    },
  },
  {
    id: 'embed_open_link',
    title: 'Open Link',
    icon: ExternalLink,
    ...embed,
    order: 20,
    available: ({ target }) => target.kind === 'embed',
    run: ({ acct, target }) => {
      if (target.kind !== 'embed') return
      const url = target.message.embeds.find(e => e.ord === target.ord)?.url
      if (url) openMessageLink(acct, url, null, false)
    },
  },
  {
    id: 'rich_embed_copy_link',
    title: 'Copy Link',
    icon: Link2,
    scope: 'message',
    targets: ['rich_embed'],
    order: 10,
    available: ({ target }) => target.kind === 'rich_embed' && target.url !== null,
    run: ({ target, acct }) => {
      if (target.kind === 'rich_embed' && target.url) void copyText(target.url, 'Copied', acct)
    },
  },
  {
    id: 'rich_embed_remove',
    title: 'Remove embed',
    danger: true,
    scope: 'message',
    targets: ['rich_embed'],
    order: 100,
    available: ({ target }) => target.kind === 'rich_embed' && target.remove !== null,
    run: ({ target }) => {
      if (target.kind === 'rich_embed') target.remove?.()
    },
  },
  {
    id: 'embed_remove_all',
    title: 'Remove all embeds',
    danger: true,
    ...embed,
    order: 120,
    available: ctx => onEmbed(ctx) !== null,
    run: ctx => {
      const t = onEmbed(ctx)
      if (t) void ctx.acct.store.getState().setPreviewsHidden(t.message.id, true)
    },
  },
  {
    id: 'link_open',
    title: 'Open Link',
    icon: ExternalLink,
    scope: 'message',
    targets: ['link'],
    available: ({ target }) => target.kind === 'link' && target.openPlace !== null,
    run: ({ acct, target }) => {
      if (target.kind !== 'link') return
      if (target.openPlace) void target.openPlace()
      else openMessageLink(acct, target.href, target.label, target.own)
    },
  },
  {
    id: 'link_copy',
    title: 'Copy Link',
    icon: Link,
    scope: 'message',
    targets: ['link'],
    available: ({ target }) => target.kind === 'link',
    run: ctx => {
      if (ctx.target.kind === 'link') void copyLinkedAddress(ctx, ctx.target.href)
    },
  },
  {
    id: 'timestamp_copy',
    title: 'Copy Timestamp',
    icon: Clock,
    scope: 'message',
    targets: ['timestamp'],
    available: ({ target }) => target.kind === 'timestamp',
    run: ({ target }) => {
      if (target.kind === 'timestamp') void copyText(target.token)
    },
  },
  {
    id: 'inbox_open',
    title: 'Jump to message',
    label: ({ target }) =>
      unnamed(
        target.kind === 'inbox' && target.entry.where.kind === 'friends'
          ? 'Open friends'
          : 'Jump to message'
      ),
    icon: ExternalLink,
    scope: 'message',
    targets: ['inbox'],
    order: 100,
    available: ({ target }) => target.kind === 'inbox',
    run: ({ target }) => {
      if (target.kind === 'inbox') target.open()
    },
  },
  {
    id: 'thread_open',
    title: 'Open thread',
    icon: MessageSquareText,
    scope: 'message',
    targets: ['thread'],
    order: 100,
    available: ({ target }) => target.kind === 'thread',
    run: ({ target }) => {
      if (target.kind === 'thread') target.open()
    },
  },
  {
    id: 'thread_jump',
    title: 'Jump to message',
    icon: ExternalLink,
    scope: 'message',
    targets: ['thread'],
    order: 110,
    available: ({ target }) => target.kind === 'thread',
    run: ({ target }) => {
      if (target.kind === 'thread') target.jump()
    },
  },
  {
    id: 'inbox_mark_read',
    title: 'Mark as read',
    icon: Check,
    scope: 'message',
    targets: ['inbox'],
    order: 110,
    available: ({ target }) => target.kind === 'inbox' && target.entry.unread,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.read()
    },
  },
  {
    id: 'inbox_star',
    title: 'Star notification',
    icon: Star,
    scope: 'message',
    targets: ['inbox'],
    order: 120,
    label: ({ target }) =>
      unnamed(target.kind === 'inbox' && target.organize?.starred ? 'Remove star' : 'Star'),
    available: ({ target }) => target.kind === 'inbox' && !!target.organize,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.star()
    },
  },
  {
    id: 'inbox_archive',
    title: 'Archive',
    icon: Archive,
    scope: 'message',
    targets: ['inbox'],
    order: 130,
    label: ({ target }) =>
      unnamed(target.kind === 'inbox' && target.organize?.archived ? 'Return to inbox' : 'Archive'),
    available: ({ target }) => target.kind === 'inbox' && !!target.organize,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.archive()
    },
  },
  {
    id: 'inbox_move',
    title: 'Move to folder',
    icon: FolderInput,
    scope: 'message',
    targets: ['inbox'],
    order: 140,
    available: ({ target }) => target.kind === 'inbox' && !!target.organize,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.file()
    },
  },
  {
    id: 'inbox_quarantine',
    title: 'Move to spam',
    icon: ShieldAlert,
    scope: 'message',
    targets: ['inbox'],
    order: 150,
    label: ({ target }) =>
      unnamed(target.kind === 'inbox' && target.organize?.spam ? 'Not spam' : 'Move to spam'),
    available: ({ target }) => target.kind === 'inbox' && !!target.organize,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.quarantine()
    },
  },
  {
    id: 'inbox_trash',
    title: 'Move to trash',
    icon: Trash2,
    scope: 'message',
    targets: ['inbox'],
    order: 152,
    available: ({ target }) => target.kind === 'inbox' && !!target.organize?.trash,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.trash?.()
    },
  },
  {
    id: 'inbox_sender',
    title: 'Filter by sender',
    icon: AtSign,
    scope: 'message',
    targets: ['inbox'],
    order: 155,
    available: ({ target }) => target.kind === 'inbox' && !!target.organize?.from,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.from?.()
    },
  },
  {
    id: 'inbox_rule',
    title: 'Create rule for sender',
    icon: ListFilter,
    scope: 'message',
    targets: ['inbox'],
    order: 160,
    available: ({ target }) => target.kind === 'inbox' && !!target.organize?.rule,
    run: ({ target }) => {
      if (target.kind === 'inbox') target.organize?.rule?.()
    },
  },
]
