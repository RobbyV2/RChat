'use client'

import { useDisplay } from '../lib/display_store'
import { doubleClickAct, doubleClickSkips } from '../lib/double_click'
import type { ContextMenuItem } from '../lib/store_types'
import { badgeLabelLook, tooltipText } from '../lib/controls'

import { Button, LinkButton } from './controls'
import { UNREADABLE_TEXT } from '../lib/sealing'
import { memo, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react'
import {
  Check,
  CircleAlert,
  Clock,
  Shield,
  ShieldAlert,
  EyeOff,
  Megaphone,
  MessageSquareText,
  Reply,
  Trash2,
} from 'lucide-react'
import { hiddenRemovedText, SLOW_HIDDEN_TEXT } from '../lib/p2p/flows'
import { previewAction } from '../lib/embed_links'
import { useChat } from '../lib/place/use_chat'
import { canQuote } from '../lib/replies'
import { isNotice } from '../lib/system_messages'
import type { Message } from '../lib/types'
import { isAutomationAuthor, isWebhookAuthor } from '../lib/webhooks'
import { longPress } from './context_menu'
import { ForwardCard, FollowSourcePill, forwardAction } from './forwards'
import { compactTimeCls, groupPadCls, gutterCls, gutterTimeCls, noticeIconCls } from './grouped_row'
import { Inset, Row } from './layout'
import { MarkdownMessage } from './markdown_message'
import { EncryptedBody, EncryptionMark } from './e2ee/dm_lock'
import { DisappearMark } from './disappearing'
import { Name } from './name'
import type { Face } from '../lib/place/looks'
import { useAuthor, useNameColor } from '../lib/place/use_looks'
import { personCalled, notAName, unnamed } from '../lib/names'
import { MessageEditor, editAction } from './message_editor'
import type { EditBinding, RowPress } from '../lib/place/row_acts'
import { focusComposerOf, holdTabStop, moveRowFocus, releaseRowFocus } from '../lib/row_focus'
import { rowKeyAct } from '../lib/row_keys'
import { RowFiles } from './row_files'
import { MessageToolbar, type ToolbarAction } from './message_toolbar'
import { KeyAvatar } from './p2p/p2p_badge'
import { PollCard } from './poll_card'
import { PostComponents } from './automations/post_components'
import { ProfileButton } from './profile_card'
import { ReactionBar } from './reactions'
import { ReplyPreview } from './replies'
import { RoleIcon } from './role_icon'
import { MessageTime, ShortTime } from './timestamp'
import { UnreadDivider } from './unread_banner'
import { UserAvatar } from './user_avatar'
import { AutomationBadge, WebhookBadge } from './webhooks'
import { plays, playsOn } from '../lib/motion/play'
import { useMessageLook } from '../lib/display_store'

// A row rises as its message arrives and fades as it is deleted.
const ARRIVES = plays('message.arrive', plays('message.remove'))

export const avatarTriggerCls =
  'block cursor-pointer rounded-full outline-offset-2 hover:opacity-85 focus-visible:outline-2 focus-visible:outline-primary'

// The author's picture: their profile opens from it, or a P2P key's avatar.
// A face with what the line shows beside the name: a followed channel's copy, or the automation
// a post was made for.
type Chipped = Face & { followed?: boolean; auto?: string }

// The automation `m` was posted for: a hosted automation's own post, or a P2P post this device
// believes a runner made for one.
const automationOf = (m: Message) =>
  isAutomationAuthor(m.author.username) ? m.author.display_name : m.automation?.name

const chipped = (m: Message, face: Face): Chipped =>
  m.follow ? { ...face, followed: true } : { ...face, auto: automationOf(m) }

function KeyChip({ face }: { face: Chipped }) {
  if (face.followed) return <FollowBadge />
  if (face.auto !== undefined) return <AutomationBadge name={face.auto} />
  return isWebhookAuthor(face.who.person.username) ? <WebhookBadge /> : null
}

function FacePicture({ face, size }: { face: Chipped; size: number }) {
  const { who } = face
  if (who.kind === 'key') return <KeyAvatar person={who.person} size={size} />
  return (
    <ProfileButton
      user={who.person}
      server={who.server}
      focusable={false}
      shape="round"
      title="View profile"
      place="flex"
    >
      <UserAvatar person={who.person} size={size} />
    </ProfileButton>
  )
}

// The author's name, role icon and badges, and `meta` (the time) after them.
function FollowBadge() {
  return (
    <Inset
      as="span"
      pad="2xs"
      inset="bar"
      title="Posted in a channel this channel follows"
      place="max-w-full shrink-0 self-center"
      justify="center"
      look="min-h-5 rounded-md bg-surface-container-high text-3xs font-semibold text-on-surface-variant"
    >
      <span className={`truncate ${badgeLabelLook}`}>FOLLOWED</span>
    </Inset>
  )
}

function FaceLine({ face, meta }: { face: Chipped; meta: ReactNode }) {
  const { who, name, color, icon } = face
  if (who.kind === 'key')
    return (
      <>
        <Name of={name} color={color} look="min-w-0 truncate text-sm font-medium" />
        <RoleIcon emoji={icon?.emoji} role={icon?.role} />
        <KeyChip face={face} />
        {meta}
      </>
    )
  return (
    <>
      <ProfileButton user={who.person} server={who.server}>
        <Name
          of={name}
          withUsername
          fit
          link
          color={color}
          place="min-w-0"
          look="truncate text-sm font-medium"
        />
      </ProfileButton>
      <RoleIcon emoji={icon?.emoji} role={icon?.role} />
      <KeyChip face={face} />
      {meta}
    </>
  )
}

// Avatar on the left; name and `meta` (the time) above `children` on the right.
export function AuthorRow({
  face,
  size,
  meta,
  children,
}: {
  face: Chipped
  size: number
  meta: ReactNode
  children: ReactNode
}) {
  return (
    <Row gap="md" align="stretch">
      <div className={gutterCls}>
        <FacePicture face={face} size={size} />
      </div>
      <div className="min-w-0 flex-1">
        <Row gap="sm" wrap lineGap="3xs" place="min-w-0">
          <FaceLine face={face} meta={meta} />
        </Row>
        {children}
      </div>
    </Row>
  )
}

// A compact row: the time, a small picture when asked for, and the name on the text's first
// line, for every message of a group.
export function CompactRow({
  face,
  ts,
  avatar,
  meta,
  reactions,
  failed,
  children,
}: {
  face: Chipped
  ts: number
  avatar: number | null
  meta: ReactNode
  reactions: ReactNode
  failed: boolean
  children: ReactNode
}) {
  // A badge or failed-send action needs its own space. Let the body continue below
  // the name if there isn't even room for a short word beside it.
  const labelled =
    failed || face.followed || face.auto !== undefined || isWebhookAuthor(face.who.person.username)
  return (
    <Row gap="sm" align="start" data-compact>
      <ShortTime ts={ts} className={compactTimeCls} />
      {avatar !== null && (
        <span className="msg-first-line flex shrink-0 items-center">
          <FacePicture face={face} size={avatar} />
        </span>
      )}
      <div className="@container/compact min-w-0 flex-1">
        <Row gap="sm" align="start" wrap lineGap="none">
          <Row
            gap="xs"
            wrap
            lineGap="3xs"
            look="msg-first-line @max-[5rem]/compact:max-w-full"
            place={labelled ? 'max-w-full' : 'max-w-1/2'}
          >
            <FaceLine face={face} meta={meta} />
          </Row>
          <div className="min-w-0 grow basis-8">{children}</div>
        </Row>
        {/* The text column alone can be narrower than a single tap target at high zoom. */}
        {reactions}
      </div>
    </Row>
  )
}

// A row that continues its author's group: the author for screen readers only (`name` is the
// name component with `look="sr-only"`), and hours and
// minutes in the avatar's place while the row is hovered or holds keyboard focus. A `status`
// (a send not delivered yet) takes the time's place and always shows.
export function GroupedRow({
  name,
  ts,
  size,
  status,
  children,
}: {
  name: ReactNode
  ts: number
  size: number
  status?: ReactNode
  children: ReactNode
}) {
  return (
    <Row gap="md" align="stretch" data-grouped>
      {name}
      <div className={gutterCls} style={{ width: size }}>
        {status ? (
          <span className={gutterStatusCls}>{status}</span>
        ) : (
          <ShortTime ts={ts} className={gutterTimeCls} />
        )}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </Row>
  )
}

const gutterStatusCls =
  'msg-first-line absolute top-0 left-1/2 flex -translate-x-1/2 items-center text-on-surface-variant'

export const timeMeta = (ts: number) => (
  <MessageTime ts={ts} className="max-w-full text-xs text-on-surface-variant" />
)

// A message with the keyboard focus: a ring inside its row, so the rows around never cover it.
const rowFocusCls = '-outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary'

// A message that mentions you: a warm wash and a bar on its left edge, in both themes.
export const mentionRowCls =
  'bg-mention before:absolute before:inset-y-0 before:left-0 before:w-0.5 before:bg-mention-bar hover:bg-mention-hover'

export const replyAction = (onClick: () => void): ToolbarAction => ({
  key: 'reply',
  label: unnamed('Reply'),
  icon: Reply,
  onClick,
})

// What a list does for its rows. One object per list, kept between renders, so a row draws again
// only when the row itself changes.
export interface RowHandlers {
  menu: (m: Message, x: number, y: number) => void
  // Shows the message a quote answers.
  jump: (id: number) => void
  edit: (m: Message) => void
  reply: (m: Message) => void
  // Puts the row on the forward clipboard.
  publish?: (m: Message) => void
  forward: (m: Message) => void
  thread: (m: Message) => void
  remove: (m: Message, skipConfirm: boolean) => void
  // The menu's rows the toolbar adds while Shift is held.
  extras?: (m: Message) => ContextMenuItem[]
  // Runs what a key or an Alt+click asks of the row's menu, as the menu would at a point.
  press?: (m: Message, what: RowPress, x: number, y: number) => void
  // Sends a failed message again, where sends can fail in place.
  retry?: (m: Message) => void
}

export interface RowProps {
  m: Message
  // The place's own key for the message, where it has one beside the number.
  event?: string
  // Its place in its author's group: only the first row shows the avatar, name and time.
  first: boolean
  last: boolean
  mentioned: boolean
  divider: boolean
  flash: boolean
  // A row of a thread panel: a smaller picture, and its delete says "reply".
  inThread?: boolean
  // The server whose members the row's notices name; null without one.
  server: string | null
  canEdit: boolean
  canEditAlt?: boolean
  editsOff?: boolean
  canReply: boolean
  canPublish?: boolean
  canForward: boolean
  // What starting or opening the row's thread is called; null when it has none to offer.
  thread: string | null
  // Whether the count of thread replies shows under the row.
  chip?: boolean
  canDelete: boolean
  // Whether the row's files and cards offer their own removal.
  canTrim?: boolean
  canRestorePreviews?: boolean
  canReact: boolean
  canUnreact: boolean
  canVote?: boolean
  // The edit box of the row while it is edited in place.
  editing: EditBinding | false
  // A place that loads nothing by itself: text shows only when there is some, and forwards
  // are drawn from the copy they carry.
  local?: boolean
  // Whether the files the place keeps with the message can be fetched.
  canFetch?: boolean
  // How far one of your own sends got, where the place tells.
  sent?: 'failed' | 'pending' | 'delivered'
  sentTip?: string
  // Whether a failed send can be sent again, and whether it can be dropped.
  canRetry?: boolean
  canDrop?: boolean
  // When a message that arrived long after it was sent was sent, in ms.
  lateAt?: number
  // A P2P server message not vouched for by a seal of its sender's device yet, or past the wait.
  seal?: 'pending' | 'unverified'
  on: RowHandlers
}

function Sent({ m, sent, sentTip, canRetry, canDrop, on }: RowProps) {
  if (sent === 'failed')
    return (
      <Row as="span" data-failed gap="xs" wrap lineGap="3xs" place="max-w-full">
        <CircleAlert size={12} aria-hidden className="text-error" />
        <span className="text-xs text-error">Not sent</span>
        {canRetry && (
          <span className="text-xs">
            <LinkButton onClick={() => on.retry?.(m)} tone="error">
              Retry
            </LinkButton>
          </span>
        )}
        {canDrop && (
          <span className="text-xs">
            <LinkButton onClick={e => on.remove(m, e.shiftKey)} tone="error">
              Delete
            </LinkButton>
          </span>
        )}
      </Row>
    )
  if (sent === 'pending')
    return (
      <span
        data-pending
        role="img"
        title={sentTip}
        aria-label="Not delivered yet"
        className="flex shrink-0 text-on-surface-variant"
      >
        <Clock size={12} />
      </span>
    )
  return (
    <span
      data-delivered
      role="img"
      title="Delivered"
      aria-label="Delivered"
      className="flex shrink-0 text-on-surface-variant"
    >
      <Check size={12} />
    </span>
  )
}

// A P2P server message its sender's device has not vouched for with a quantum-safe seal: not
// yet, or not within the wait.
function SealMark({ seal }: { seal: 'pending' | 'unverified' }) {
  const text = seal === 'unverified' ? 'Not verified' : 'Not verified yet'
  return (
    <span
      data-seal={seal}
      role="img"
      aria-label={text}
      {...tooltipText(text)}
      className={`flex shrink-0 ${seal === 'unverified' ? 'text-error' : 'text-on-surface-variant'}`}
    >
      {seal === 'unverified' ? <ShieldAlert size={12} /> : <Shield size={12} />}
    </span>
  )
}

function Late({ at }: { at: number }) {
  return (
    <span
      data-late
      {...tooltipText(`Sent ${new Date(at).toLocaleString()}`)}
      className="max-w-full text-2xs text-on-surface-variant italic"
    >
      sent earlier, arrived later
    </span>
  )
}

// One message of a list, in a hosted channel or DM, a P2P room or conversation, or a thread of
// any of them.
export const MessageRow = memo(function MessageRow(props: RowProps) {
  const { m, first, last, mentioned, divider, flash, on } = props
  const face = useAuthor(m, props.event)
  const quoteColor = useNameColor(m.reply_to?.author)
  const { inThread = false, local = false, chip = false, canTrim = false, editing } = props
  const { canReact, canDelete } = props
  const look = useMessageLook(inThread)
  const doubleClick = useDisplay(s => s.display.doubleClick)
  const size = look.avatar ?? 0
  const actions: ToolbarAction[] = []
  const chat = useChat()
  const previews = previewAction(m, canTrim, props.canRestorePreviews ?? props.canEdit)
  if (previews)
    actions.push({
      key: 'previews',
      label: notAName(previews),
      icon: EyeOff,
      onClick: () => chat.setPreviewsHidden(m, !m.embeds_hidden, props.event),
    })
  if ((props.canEdit || props.canEditAlt) && !editing)
    actions.push(editAction(() => on.edit(m), props.canEditAlt))
  if (props.canReply && canQuote(m)) actions.push(replyAction(() => on.reply(m)))
  if (props.canPublish && m.published_at == null && on.publish)
    actions.push({
      key: 'publish',
      label: notAName('Publish'),
      icon: Megaphone,
      onClick: () => on.publish?.(m),
    })
  if (props.canForward) actions.push(forwardAction(() => on.forward(m)))
  if (props.thread !== null && !isNotice(m))
    actions.push({
      key: 'thread',
      label: notAName(props.thread),
      icon: MessageSquareText,
      onClick: () => on.thread(m),
    })
  if (canDelete)
    actions.push({
      key: 'delete',
      label: unnamed(
        inThread
          ? 'Delete reply (hold Shift to skip confirmation)'
          : 'Delete message (hold Shift to skip confirmation)'
      ),
      icon: Trash2,
      danger: true,
      onClick: e => on.remove(m, e.shiftKey),
    })
  const editor = editing ? (
    <MessageEditor binding={editing} bodyOn={!props.editsOff} currentText={m.content} />
  ) : undefined
  const files =
    local && !m.unreadable ? <RowFiles m={m} canFetch={props.canFetch === true} /> : null
  const reactions = (
    <ReactionBar
      m={m}
      canReact={canReact}
      canRemove={props.canUnreact}
      onThread={chip ? () => on.thread(m) : undefined}
    />
  )
  const body = (
    <>
      {m.follow && !m.unreadable && <FollowSourcePill follow={m.follow} />}
      {m.publish_missed && m.published_at == null && !m.unreadable && (
        <Row gap="xs" wrap look="text-xs text-on-surface-variant">
          Not sent to followers
          {props.canPublish && on.publish && (
            <Button size="sm" onClick={() => on.publish?.(m)}>
              Publish
            </Button>
          )}
        </Row>
      )}
      {m.unreadable ? (
        <p data-unreadable className="text-sm italic text-on-surface-variant">
          {UNREADABLE_TEXT}
        </p>
      ) : m.forward ? (
        <ForwardCard
          m={m}
          canDelete={canTrim}
          local={local}
          files={files}
          event={props.event}
          canRestorePreviews={props.canRestorePreviews}
        />
      ) : m.kind === 'poll' ? (
        <PollCard m={m} canVote={props.canVote ?? false} event={props.event} />
      ) : m.e2ee ? (
        <EncryptedBody
          m={m}
          canDelete={canTrim}
          canVote={props.canVote ?? false}
          event={props.event}
          editor={editor}
        />
      ) : (
        (!local || m.content.trim() !== '' || !!m.rich_embeds?.length || editor) && (
          <MarkdownMessage
            message={m}
            canDelete={canTrim}
            event={props.event}
            editor={editor}
            canRestorePreviews={props.canRestorePreviews}
          />
        )
      )}
      {!m.forward && files}
      {!!automationOf(m) && !m.forward && <PostComponents m={m} event={props.event} />}
      {!first && !look.compact && !m.e2ee && m.dm_id !== null && <EncryptionMark m={m} />}
      {!look.compact && reactions}
    </>
  )
  const publication =
    m.published_at == null ? null : (
      <span
        role="img"
        aria-label="Published to followers"
        title="Published to followers"
        className="inline-flex shrink-0 text-on-surface-variant"
      >
        <Megaphone size={12} aria-hidden />
      </span>
    )
  const seal = props.seal ? <SealMark seal={props.seal} /> : null
  const sent = props.sent ? <Sent {...props} /> : null
  const status =
    seal || sent ? (
      <>
        {seal}
        {sent}
      </>
    ) : null
  // The keys of the row while it has the focus itself: a control inside it keeps its own.
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const row = e.currentTarget
    if (e.target !== row) return
    const act = rowKeyAct(e)
    if (!act) return
    const { left, top } = row.getBoundingClientRect()
    const [x, y] = [left + 24, top + 24]
    if (act.kind === 'copy') {
      // Selected text is the browser's to copy.
      if (window.getSelection()?.toString()) return
      on.press?.(m, 'copy', x, y)
    } else if (act.kind === 'move') moveRowFocus(row, act.to)
    else if (act.kind === 'leave') focusComposerOf(row)
    else if (act.kind === 'menu') on.menu(m, x, y)
    else if (act.kind === 'edit') {
      if ((props.canEdit || props.canEditAlt) && !isNotice(m)) on.edit(m)
    } else if (act.kind === 'reply') {
      if (props.canReply && canQuote(m)) on.reply(m)
    } else if (act.kind === 'forward') {
      if (props.canForward) on.forward(m)
    } else if (act.kind === 'thread') {
      if (props.thread !== null && !isNotice(m)) on.thread(m)
    } else if (act.kind === 'delete') {
      if (canDelete) on.remove(m, act.skipConfirm)
    } else if (act.kind === 'react')
      row.querySelector<HTMLElement>('[data-toolbar] [aria-haspopup="dialog"]')?.click()
    else on.press?.(m, act.kind, x, y)
    e.preventDefault()
    e.stopPropagation()
  }
  // Alt+click marks the conversation unread from the row, except on a control, link or media.
  const onClick = (e: MouseEvent<HTMLDivElement>) => {
    if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || doubleClickSkips(e.target, '')) return
    e.preventDefault()
    on.press?.(m, 'unread', e.clientX, e.clientY)
  }
  return (
    <div ref={ARRIVES} data-row data-mid={m.id} data-event={props.event}>
      {divider && <UnreadDivider />}
      <div
        ref={playsOn('message.send', props.sent === 'pending' ? 0 : 1)}
        {...longPress((x, y) => on.menu(m, x, y))}
        tabIndex={-1}
        data-row-focus=""
        onFocus={e => {
          if (e.target === e.currentTarget) holdTabStop(e.currentTarget)
        }}
        onBlur={e => {
          if (e.target === e.currentTarget && e.relatedTarget) releaseRowFocus(e.currentTarget)
        }}
        onKeyDown={editing ? undefined : onKey}
        onClick={onClick}
        onDoubleClick={
          doubleClick && !editing
            ? e => {
                if (doubleClickSkips(e.target, window.getSelection()?.toString() ?? '')) return
                const act = doubleClickAct(
                  !!props.canEdit && !isNotice(m),
                  !!props.canReply && canQuote(m)
                )
                if (act === 'edit') on.edit(m)
                else if (act === 'reply') on.reply(m)
              }
            : undefined
        }
        data-flash={flash ? '' : undefined}
        data-mentioned={mentioned ? '' : undefined}
        className={`group relative ${rowFocusCls} ${groupPadCls(first, last)} ${mentioned ? mentionRowCls : inThread ? 'hover:bg-surface-container' : 'hover:bg-surface-container-low'}`}
      >
        {m.reply_to && (
          <ReplyPreview
            quote={m.reply_to}
            avatar={look.compact ? 'time' : size}
            color={quoteColor}
            local={local}
            onJump={on.jump}
          />
        )}
        {look.compact ? (
          <CompactRow
            face={chipped(m, face)}
            failed={props.sent === 'failed'}
            ts={m.created_at}
            avatar={look.avatar}
            reactions={reactions}
            meta={
              <>
                {props.lateAt !== undefined && <Late at={props.lateAt} />}
                <EncryptionMark m={m} />
                <DisappearMark m={m} />
                {publication}
                {status}
              </>
            }
          >
            {body}
          </CompactRow>
        ) : first ? (
          <AuthorRow
            face={chipped(m, face)}
            size={size}
            meta={
              <>
                {timeMeta(m.created_at)}
                {props.lateAt !== undefined && <Late at={props.lateAt} />}
                <EncryptionMark m={m} />
                <DisappearMark m={m} />
                {publication}
                {status}
              </>
            }
          >
            {body}
          </AuthorRow>
        ) : (
          <GroupedRow
            name={<Name of={face.name} withUsername look="sr-only" />}
            ts={m.created_at}
            size={size}
            status={
              props.sent === 'pending'
                ? status
                : (publication ??
                  (m.e2ee || m.expires_at ? (
                    <>
                      {m.e2ee && <EncryptionMark m={m} />}
                      <DisappearMark m={m} />
                    </>
                  ) : null))
            }
          >
            {body}
          </GroupedRow>
        )}
        <MessageToolbar
          m={m}
          react={canReact}
          actions={actions}
          onMore={(x, y) => on.menu(m, x, y)}
          extras={on.extras && (() => on.extras?.(m) ?? [])}
        />
      </div>
    </div>
  )
})

function HiddenLine({
  m,
  divider,
  attrs,
  children,
}: {
  m: Message
  divider: boolean
  attrs: Record<string, string>
  children: ReactNode
}) {
  return (
    <div data-row data-mid={m.id}>
      {divider && <UnreadDivider />}
      <Inset {...attrs} row pad="md" inset="line" gap="md" align="start">
        <span className={`${noticeIconCls} text-on-surface-variant`}>
          <EyeOff size={16} aria-hidden />
        </span>
        <p className="min-w-0 flex-1 text-message wrap-anywhere text-on-surface-variant italic">
          {children} <MessageTime ts={m.created_at} className="text-xs not-italic opacity-70" />
        </p>
      </Inset>
    </div>
  )
}

// In place of a message sent around the time its author was removed.
export function RemovedRow({ m, divider }: { m: Message; divider: boolean }) {
  const [before, after] = hiddenRemovedText('\u0000').split('\u0000')
  return (
    <HiddenLine m={m} divider={divider} attrs={{ 'data-hidden-row': 'removed' }}>
      {before}
      <Name of={personCalled(m.author.display_name, m.author.username)} />
      {after}
    </HiddenLine>
  )
}

// In place of your own message that slow mode hides.
export function SlowHiddenRow({ m, divider }: { m: Message; divider: boolean }) {
  return (
    <HiddenLine m={m} divider={divider} attrs={{ 'data-hidden-row': 'slow' }}>
      {SLOW_HIDDEN_TEXT}
    </HiddenLine>
  )
}
