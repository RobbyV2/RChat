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
import { copyLinkedAddress } from './place_links'
import { openMessageLink } from '../link_open'
import { copyText } from '../clipboard'
import { pollClosed, votersShown } from '../polls'
import { managesPoll, pollOpenHere } from '../polls_store'
import { pollAtTime } from '../p2p/polls'
import { sealedPollOps } from '../place/polls'
import { sealedPollOf, sealedTextOf } from '../slices/e2ee'
export { managesPoll } from '../polls_store'
import { selectable } from '../selection'
import { canDeleteIn } from '../selection_store'
import { messageServer, myPerms } from '../store'
import { isNotice } from '../system_messages'
import { messageStampToken } from '../timestamps'
import { Perm, hasPerm, type Message } from '../types'
import { isWebhookMessage, webhookIdOf } from '../webhooks'
import { messageFlags } from '../place/rows'
import { publishIn } from '../place/following'
import { openReport } from '../place/moderation'
import { HostedDm, HostedServer, P2pRoom } from '../place/place'
import type { ReportPlace } from '../place/reports'
import { signedIn } from './global'
import type { Action, ActionCtx } from './types'
import { unnamed } from '../names'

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
    return s.settings.server_reports ? HostedServer.open(ctx.acct, server) : null
  if (m.dm_id === null || !s.settings.instance_reports) return null
  if (m.e2ee && s.e2ee.shown[m.id]?.kind !== 'ok') return null
  return HostedDm.open(ctx.acct, m.dm_id)
}

const publicationAction = (on: boolean): Action => ({
  id: on ? 'message_publish' : 'message_unpublish',
  title: on ? 'Publish' : 'Unpublish',
  icon: Megaphone,
  ...message,
  order: 135,
  available: ctx => !!flags(ctx)?.canPublish && (ctx.message?.published_at == null) === on,
  run: withMessage((m, _list, ctx) => {
    const server = messageServer(ctx.s, m)
    if (server !== null && m.channel_id !== null)
      publishIn(HostedServer.open(ctx.acct, server), String(m.channel_id), String(m.id), on)
  }),
})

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
const unfollowSource = (id: string, target: 'message' | 'p2p_message'): Action => ({
  id,
  scope: target === 'message' ? 'message' : 'p2p',
  title: 'Unfollow source channel',
  icon: Trash2,
  targets: [target],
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
})

export const messageActions: Action[] = [
  unfollowSource('message_unfollow_source', 'message'),
  unfollowSource('p2p_message_unfollow_source', 'p2p_message'),

  {
    id: 'message_pause_guest',
    title: 'Pause guest posting',
    icon: Clock,
    ...message,
    order: 290,
    danger: true,
    available: ctx => {
      const at = onMessage(ctx)
      if (!at || !signedIn(ctx.s) || !isGuestName(at.m.author.username)) return false
      const name = messageServer(ctx.s, at.m)
      return name !== null && hasPerm(myPerms(ctx.s, name), Perm.TimeoutMembers)
    },
    run: withMessage((m, _list, ctx) =>
      ctx.acct.store.getState().askConfirm({
        title: 'Pause guest posting?',
        body: 'Stops this guest and new guest sessions from their address from posting here for 10 minutes.',
        confirm: 'Pause posting',
        action: () => {
          void sendTo(ctx.acct, ask.pauseGuestPosting(m.id)).catch(
            ctx.acct.lifetime.inSession((e: Error) => ctx.acct.store.getState().setError(e.message))
          )
        },
      })
    ),
  },
  {
    id: 'message_edit',
    title: 'Edit Message',
    label: ctx => unnamed(flags(ctx)?.canEditAlt ? 'Edit Image Description' : 'Edit Message'),
    icon: Pencil,
    ...message,
    order: 100,
    available: ctx => {
      const row = flags(ctx)
      return !!row && (row.canEdit || !!row.canEditAlt)
    },
    run: withMessage((m, list, ctx) => ctx.acct.store.getState().startEdit(list, m)),
  },
  {
    id: 'message_previews',
    title: 'Remove Embeds',
    label: ctx => unnamed(onMessage(ctx)?.m.embeds_hidden ? 'Show Embeds' : 'Remove Embeds'),
    icon: EyeOff,
    ...message,
    order: 105,
    available: ctx => {
      const at = onMessage(ctx)
      const f = flags(ctx)
      return !!at && !!f && !!previewAction(at.m, !!f.canTrim, f.canRestorePreviews ?? f.canEdit)
    },
    run: withMessage(
      (m, _list, ctx) => void ctx.acct.store.getState().setPreviewsHidden(m.id, !m.embeds_hidden)
    ),
  },
  {
    id: 'message_reply',
    title: 'Reply',
    icon: Reply,
    ...message,
    order: 110,
    available: ctx => !!flags(ctx)?.canReply,
    run: withMessage((m, list, ctx) => ctx.acct.store.getState().startReply(list, m)),
  },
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
    id: 'message_open_original',
    title: 'Open original message',
    icon: ExternalLink,
    ...message,
    order: 125,
    available: ctx => {
      const pill = originOf(ctx)
      return pill?.kind === 'open' || (pill?.kind === 'dm' && pill.open)
    },
    run: withMessage((m, _list, ctx) => void ctx.acct.store.getState().openForward(m)),
  },
  {
    id: 'message_open_source_server',
    title: 'Open server',
    icon: Server,
    ...message,
    order: 126,
    available: ctx => originOf(ctx)?.kind === 'open',
    run: ctx => {
      const pill = originOf(ctx)
      if (pill?.kind === 'open') void ctx.acct.store.getState().openServer(pill.server.key)
    },
  },
  {
    id: 'message_thread',
    title: 'Reply in thread',
    label: ctx => unnamed(flags(ctx)?.thread === 'View thread' ? 'View thread' : 'Reply in thread'),
    icon: MessageSquareText,
    ...message,
    order: 130,
    available: ctx => !!flags(ctx)?.thread,
    run: withMessage((m, _list, ctx) => void ctx.acct.store.getState().openThread(m)),
  },
  publicationAction(true),
  publicationAction(false),
  {
    id: 'message_mark_unread',
    title: 'Mark Unread',
    icon: Mail,
    ...message,
    order: 290,
    available: ctx => {
      const at = onMessage(ctx)
      return (
        !!at &&
        !!ctx.s.me &&
        !ctx.s.guest &&
        !at.m.thread_root_id &&
        /^[cd]\d+$/.test(at.list) &&
        !isNotice(at.m)
      )
    },
    run: withMessage((m, list, ctx) => ctx.acct.store.getState().markUnread(list, m)),
  },
  {
    id: 'message_pin',
    title: 'Pin Message',
    icon: Pin,
    ...message,
    order: 300,
    available: ctx => !!flags(ctx)?.canPin && !ctx.message?.pinned_at,
    run: withMessage((m, _list, ctx) => void ctx.acct.store.getState().pinMessage(m.id)),
  },
  {
    id: 'message_unpin',
    title: 'Unpin Message',
    icon: PinOff,
    ...message,
    order: 300,
    available: ctx => !!flags(ctx)?.canPin && !!ctx.message?.pinned_at,
    run: withMessage((m, _list, ctx) => void ctx.acct.store.getState().unpinMessage(m.id)),
  },
  {
    id: 'poll_voters',
    title: 'View Votes',
    icon: Users,
    ...message,
    order: 310,
    available: ctx => {
      const at = onMessage(ctx)
      const sealed = at?.m.e2ee ? sealedPollOf(ctx.s, at.m) : undefined
      return (
        !!at &&
        (sealed
          ? votersShown(pollAtTime(sealed, nowSec(ctx)))
          : at.m.kind === 'poll' && votersShown(at.m.poll)) &&
        (!!ctx.s.me || !!threadRow(ctx))
      )
    },
    run: withMessage((m, _list, ctx) => {
      const sealed = m.e2ee ? sealedPollOf(ctx.s, m) : undefined
      ctx.acct.store.getState().openDialog({
        kind: 'poll_voters',
        message: sealed ? { ...m, kind: 'poll', poll: sealed.poll } : m,
        ...(sealed ? { source: sealedPollOps(ctx.acct, m) } : {}),
      })
    }),
  },
  {
    id: 'poll_close',
    title: 'Close Poll',
    icon: Lock,
    ...message,
    order: 320,
    available: ctx => {
      const at = onMessage(ctx)
      const sealed = at?.m.e2ee ? sealedPollOf(ctx.s, at.m) : undefined
      if (at && sealed)
        return (
          at.m.author.username === ctx.s.me?.username &&
          ctx.s.e2ee.device?.state === 'active' &&
          !pollAtTime(sealed, nowSec(ctx)).closed
        )
      return !!at?.m.poll && managesPoll(ctx.s, at.m) && !pollClosed(at.m.poll)
    },
    run: withMessage((m, _list, ctx) => {
      const s = ctx.acct.store.getState()
      if (!m.e2ee) return void s.closePoll(m.id)
      void s.e2eeAnnotate(m, { kind: 'poll_close' }).catch((e: unknown) => s.setError(errorText(e)))
    }),
  },
  {
    id: 'poll_reopen',
    title: 'Reopen Poll',
    icon: LockOpen,
    ...message,
    order: 320,
    available: ctx => {
      const at = onMessage(ctx)
      return (
        !!at?.m.poll &&
        managesPoll(ctx.s, at.m) &&
        pollClosed(at.m.poll) &&
        pollOpenHere(ctx.s, at.m)
      )
    },
    run: withMessage((m, _list, ctx) => void ctx.acct.store.getState().reopenPoll(m.id)),
  },
  {
    id: 'message_select',
    title: 'Select Message',
    icon: SquareCheckBig,
    ...message,
    order: 500,
    available: ctx => {
      const at = onMessage(ctx)
      return (
        !!at &&
        signedIn(ctx.s) &&
        !threadRow(ctx)?.root &&
        selectable(at.m, canDeleteIn(ctx.s, at.list, at.m))
      )
    },
    run: withMessage((m, list, ctx) => ctx.acct.store.getState().startSelection(list, m)),
  },
  {
    id: 'message_delete',
    title: 'Delete Message',
    icon: Trash2,
    danger: true,
    ...message,
    order: 510,
    orderFor: ctx => (ctx.message && isNotice(ctx.message) ? 495 : 510),
    available: ctx => !!flags(ctx)?.canDelete,
    run: withMessage((m, _list, ctx) => ctx.acct.store.menu.confirmDeleteMessage(m.id)),
  },
  {
    id: 'message_report',
    title: 'Report Message',
    icon: Flag,
    ...message,
    order: 520,
    available: ctx => {
      const at = onMessage(ctx)
      return !!at && reportPlace(ctx, at.m) !== null
    },
    run: withMessage((m, _list, ctx) => {
      const place = reportPlace(ctx, m)
      if (place)
        openReport(place, {
          kind: 'message',
          id: String(m.id),
          channel: String(m.channel_id ?? m.dm_id),
        })
    }),
  },
  {
    id: 'message_copy_text',
    title: 'Copy Text',
    icon: Copy,
    ...message,
    order: 900,
    available: ctx =>
      copiesAll(ctx) &&
      !!(ctx.message?.e2ee ? sealedTextOf(ctx.s, ctx.message) : ctx.message?.content)?.trim(),
    run: withMessage(
      (m, _list, ctx) => void copyText((m.e2ee ? sealedTextOf(ctx.s, m) : m.content) ?? '')
    ),
  },
  {
    id: 'message_copy_link',
    title: 'Copy Message Link',
    icon: Link,
    ...message,
    order: 910,
    available: ctx => copiesAll(ctx) && !!ctx.message && linkOf(ctx, ctx.message) !== null,
    run: withMessage((m, _list, ctx) => {
      const link = linkOf(ctx, m)
      if (link) void copyLinkedAddress(ctx, link)
    }),
  },
  {
    id: 'message_copy_timestamp',
    title: 'Copy Timestamp',
    icon: Clock,
    ...message,
    order: 920,
    available: copiesAll,
    run: withMessage(m => void copyText(messageStampToken(m.created_at))),
  },
  {
    id: 'message_copy_id',
    title: 'Copy Message ID',
    icon: Hash,
    ...message,
    order: 930,
    available: ctx => onMessage(ctx) !== null,
    run: withMessage(m => void copyText(String(m.id))),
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
