'use client'

import { ChatFoot } from './chat_foot'
import { JoinBanner } from './onboarding_join'
import { OnlyYouRow } from './only_you'
import { inChannel, noticeGaps } from '../lib/only_you'
import { isNotice } from '../lib/system_messages'
import { sealedDm } from '../lib/e2ee/search'
import { Name } from './name'
import { asAccount } from '../lib/people'
import { personCalled, personName } from '../lib/names'
import { StoredLock } from './storage_settings'
import { AccountTrustMark, DmTrustBanner } from './e2ee/dm_trust'
import { ViewActorTag } from './view_actor'
import { useP2pApp } from '../lib/client/p2p_react'

import { useAccount } from '../lib/client/react'
import { copyText } from '../lib/clipboard'
import { BLOCKED } from '../lib/guard_text'

import { Fragment, useEffect, useMemo, useRef } from 'react'
import { Lock, MessagesSquare, NotebookPen, Search, Users } from 'lucide-react'
import { newSince } from '../lib/lists'
import { SELF_DM_TEXT, SELF_DM_TITLE } from '../lib/dm_list'
import { dayStarts } from '../lib/date_dividers'
import { useLive } from '../lib/place/react'
import { useCompose } from '../lib/place/use_composer'
import { useGate } from './composer_gate'
import { openActionMenu } from '../lib/actions/menu'
import { ChannelTitle, PaneActions, PaneHeader } from './pane_header'
import { hostedViewSwitches } from '../lib/place/features'
import {
  useMask,
  useStore,
  viewKey,
  allPings,
  type ContextMenuOptions,
  type Outgoing,
} from '../lib/store'
import { fileKind } from '../lib/file_card'
import { FileCardBody } from './file_card'
import type { Message, UserRef } from '../lib/types'
import { UserAvatar } from './user_avatar'
import { UnreadDivider } from './unread_banner'
import { DateDivider } from './date_divider'
import { MarkdownMessage } from './markdown_message'
import { ShownName } from './shown_user'
import { longPress, useMedia } from './context_menu'
import { ProfileButton } from './profile_card'
import { DmCallStage, useCallShare, VoiceGrid } from './voice_grid'
import { FollowNotice } from './channel_follows'
import { TicketBar } from './tickets/bar'
import { ServerCommands } from './server_commands'
import { CallButtons } from './call_buttons'
import { useChatScroll, useFocusMessage, useScrollAnchor } from './viewport_height'
import { useOwnServer } from './ui'
import { showsUsername } from '../lib/display_name'
import { groupPadCls } from './grouped_row'
import { QuickReactions, rowAt } from './reactions'
import { ReplyPreview } from './replies'
import { ForwardCard } from './forwards'
import { ChatEmpty, MessageList, NewerOnSight, listEnds, type NewestRow } from './message_list'
import { AuthorRow, GroupedRow } from './message_row'
import { useFace } from '../lib/place/use_looks'
import { useRows } from '../lib/place/use_rows'
import { useLoadedPeople } from '../lib/place/use_looks'
import { useMessages } from '../lib/place/use_messages'
import { PinsWindow } from './pins'
import { ChatRow } from './listed_row'
import { HostedDm, HostedServer } from '../lib/place/place'
import { useRowHandlers } from './row_handlers'
import { useFileDrop } from './file_drop'
import { useRowFlags } from './row_flags'
import { ThreadsWindow } from './threads'
import { hostedDmSeal } from '../lib/sealing'
import { messagePlaces, type GroupPlace } from '../lib/message_groups'
import { BlockedList } from './blocking'
import { Row, Stack, Surface } from './layout'
import { BulkJobBar, SelectionBar, useChatEscape, useSelectionKeys } from './selection'
import { ChatWorkNotices } from './own_load'
import { HostedForumView } from './forum/hosted_view'
import { Button, IconButton, LinkButton } from './controls'
import { playsOn } from '../lib/motion/play'

export { groupPadCls } from './grouped_row'

const EMPTY: Message[] = []

const EMPTY_OUT: Outgoing[] = []

// The other person in a DM's header: avatar and name, opening their profile.
export function DmPeer({ other }: { other: UserRef }) {
  return (
    <ProfileButton user={other} server={null} shape="round">
      <Surface
        as="span"
        row
        pad="sm"
        inset="chip"
        gap="sm"
        tone="plain"
        radius="full"
        look="hover:bg-surface-container-high"
        place="min-w-0"
      >
        <span className={`flex shrink-0 ${showsUsername(other) ? 'max-sm:hidden' : ''}`.trim()}>
          <UserAvatar person={asAccount(other, 'dm')} size={24} />
        </span>
        <Name of={personName(asAccount(other, 'dm'))} withUsername look="truncate" />
      </Surface>
    </ProfileButton>
  )
}

const NO_NAMES: string[] = []
const unreadDivider = <UnreadDivider />

// The new messages banner of a hosted list: counted from the loaded rows, or asked of the server
// while the first unread message or the newest one isn't loaded (`away`: the unread part is above
// or below what is loaded).

export const reactHeader = (m: Message, x: number, y: number): ContextMenuOptions => ({
  header: <QuickReactions m={m} anchor={rowAt(x, y)} />,
})

const outgoingLabel = (o: Outgoing) =>
  o.status === 'failed'
    ? o.blocked === undefined
      ? 'Failed to send'
      : BLOCKED
    : o.status === 'sending'
      ? 'Sending'
      : 'Queued'

// One of my sends on its way: a header row with its status, or dimmed under the group it joins.
// The file of a send on its way: its card, with the upload's progress and Cancel upload while
// the file goes up to the instance.
function OutgoingFile({ o, onCancel }: { o: Outgoing; onCancel: () => void }) {
  const file = o.pending?.file
  const shown = useMask(true, false)(file?.name ?? '')
  if (!o.pending || !file) return null
  const uploading = o.pending.mode === 'server' && o.status !== 'failed'
  return (
    <FileCardBody
      name={file.name}
      shown={shown}
      kind={fileKind(file.name, file.type || null)}
      size={file.size}
      progress={o.upload ? { got: o.upload.sent, total: o.upload.total } : null}
      primary={null}
      leaving={uploading ? 'Uploading' : undefined}
      onCancel={uploading && (o.status === 'queued' || o.upload) ? onCancel : undefined}
      data={{ 'data-outgoing-file': o.status }}
      open={null}
    />
  )
}

export function OutgoingRow({
  o,
  author,
  server,
  place,
  size,
  onJump,
  onRetry,
  onCancel,
  onEdit,
  onCopy,
}: {
  o: Outgoing
  author: UserRef
  server: string | null
  place: GroupPlace
  size: number
  onJump: (id: number) => void
  onRetry: () => void
  onCancel: () => void
  onEdit: () => void
  onCopy: () => void
}) {
  const failed = o.status === 'failed'
  const blocked = failed && o.blocked !== undefined
  const label = outgoingLabel(o)
  const face = useFace(author)
  // A send with a file keeps its card at full strength, for the bar and Cancel upload; only its
  // text waits dimmed.
  const carded = o.pending !== null && !failed
  const text = o.msg.forward ? (
    <ForwardCard m={o.msg} canDelete={false} sending />
  ) : (
    <MarkdownMessage message={o.msg} canDelete={false} />
  )
  const body = (
    <>
      {carded ? <div className="opacity-50">{text}</div> : text}
      {o.pending && <OutgoingFile o={o} onCancel={onCancel} />}
      {blocked && o.blocked && <p className="text-xs text-error">{o.blocked}</p>}
      {failed && (
        <Row gap="sm" wrap lineGap="3xs" text="xs" look="msg-part font-medium">
          {blocked ? (
            <>
              <LinkButton onClick={onEdit}>Edit</LinkButton>
              <LinkButton onClick={onCopy}>Copy</LinkButton>
            </>
          ) : (
            <LinkButton onClick={onRetry}>Retry</LinkButton>
          )}
          <LinkButton onClick={onCancel} tone="error">
            Delete
          </LinkButton>
        </Row>
      )}
    </>
  )
  return (
    <div
      className={`group relative ${groupPadCls(place.first, place.last)} ${failed || carded ? '' : 'opacity-50'}`}
    >
      {o.msg.reply_to && <ReplyPreview quote={o.msg.reply_to} avatar={size} onJump={onJump} />}
      {place.first ? (
        <AuthorRow
          face={face}
          size={size}
          meta={
            <span
              className={`max-w-full text-xs ${failed ? 'text-error' : 'text-on-surface-variant'}`}
            >
              {label}
            </span>
          }
        >
          {body}
        </AuthorRow>
      ) : (
        <GroupedRow
          name={<ShownName user={author} server={server} look="sr-only" />}
          ts={o.msg.created_at}
          size={size}
        >
          <span className="sr-only">{label}</span>
          {body}
        </GroupedRow>
      )}
    </div>
  )
}

const ALONE: GroupPlace = { first: true, last: true }

// My sends on their way below a list; `places` are theirs from the list's grouping.
// `dayAbove`: the time of the last row shown above the sends, for their date lines.
export function OutboxRows({
  msgKey,
  outgoing,
  places,
  dayAbove,
  size = 36,
}: {
  msgKey: string
  outgoing: readonly Outgoing[]
  places: readonly GroupPlace[]
  dayAbove: number | null
  size?: number
}) {
  const me = useStore(s => s.me)
  const server = useStore(s => (s.view?.kind === 'channel' ? s.view.server : null))
  const retryOutgoing = useStore(s => s.retryOutgoing)
  const cancelOutgoing = useStore(s => s.cancelOutgoing)
  const editOutgoing = useStore(s => s.editOutgoing)
  const acct = useAccount()
  const jumpTo = useStore(s => s.jumpTo)
  const jump = (id: number) => void jumpTo(msgKey, id)
  const days = useMemo(
    () =>
      dayStarts(
        outgoing.map(o => o.msg.created_at),
        dayAbove
      ),
    [outgoing, dayAbove]
  )
  if (!me || !outgoing.length) return null
  return (
    <>
      {outgoing.map((o, i) => (
        <Fragment key={o.tempId}>
          {days.has(i) && <DateDivider at={o.msg.created_at} />}
          <OutgoingRow
            o={o}
            author={me}
            server={server}
            place={places[i] ?? ALONE}
            size={size}
            onJump={jump}
            onRetry={() => retryOutgoing(msgKey, o.tempId)}
            onCancel={() => cancelOutgoing(msgKey, o.tempId)}
            onEdit={() => editOutgoing(msgKey, o.tempId)}
            onCopy={() => void copyText(o.msg.content, 'Copied', acct)}
          />
        </Fragment>
      ))}
    </>
  )
}

function EmptyConversation() {
  const { gate, shut } = useGate(useCompose('main'))
  const writable = !shut || gate?.kind === 'guestWrite'
  return (
    <ChatEmpty
      title="No messages here yet"
      line={writable ? 'Be the first to say something.' : null}
    />
  )
}

// Your DM with yourself while it is empty: what the space is for.
function SelfDmEmpty() {
  const me = useStore(s => s.me)
  return (
    <Surface tone="plain" radius="none" pad="xl" place="h-full" data-self-dm-empty>
      <Stack gap="md" align="center" justify="center" place="flex-1">
        {me ? (
          <span className="flex shrink-0 rounded-full ring-4 ring-secondary-container">
            <UserAvatar person={asAccount(me, 'own')} size={64} />
          </span>
        ) : (
          <NotebookPen size={40} className="text-on-surface-variant" />
        )}
        <span className="text-center text-2xl font-semibold text-on-surface">{SELF_DM_TITLE}</span>
        <span className="max-w-md text-center text-sm text-on-surface-variant">{SELF_DM_TEXT}</span>
      </Stack>
    </Surface>
  )
}

function OpenPins() {
  return <PinsWindow />
}

// A channel the site admin has not opened as staff, in place of its messages.
function StaffShut({ channel }: { channel: number }) {
  const ask = useStore(s => s.askStaffView)
  return (
    <Surface tone="plain" radius="none" pad="xl" place="flex-1">
      <Stack gap="md" align="center" justify="center" place="flex-1">
        <Lock size={32} className="text-on-surface-variant" />
        <span className="text-center text-lg font-semibold text-on-surface-variant">
          Confirm to open this channel
        </span>
        <Button onClick={() => ask(channel)} variant="filled" size="md">
          Open channel
        </Button>
      </Stack>
    </Surface>
  )
}

function useChannelReplies(channelId: number | undefined) {
  const kept = useStore(s => (channelId === undefined ? null : s.onlyYou))
  const dismiss = useStore(s => s.dismissNotices)
  return useMemo(() => {
    if (!kept || channelId === undefined) return []
    return inChannel(kept, channelId).map(n => ({
      key: n.id,
      ts: n.created_at,
      body: (
        <OnlyYouRow
          channel
          text={n.text}
          ts={n.created_at}
          kind={n.kind}
          onDismiss={() => void dismiss([n.id])}
        />
      ),
    }))
  }, [kept, channelId, dismiss])
}

export function MessagePane({ onMenu, onMembers }: { onMenu: () => void; onMembers: () => void }) {
  const identity = useP2pApp()
  const p2pMarkAll = identity?.p2pMarkAll

  const acct = useAccount()

  const me = useStore(s => s.me)
  const guest = useStore(s => s.guest)
  const view = useStore(s => s.view)
  const shut = useStore(s => s.staffShut !== null && s.staffShut === s.view)
  const detail = useStore(s => (s.view?.kind === 'channel' ? s.servers[s.view.server] : undefined))
  const dm = useStore(s => {
    const v = s.view
    return v?.kind === 'dm' ? s.dms.find(d => d.id === v.dmId) : undefined
  })
  const messages = useStore(s => (s.view ? s.messages[viewKey(s.view)] : undefined)) ?? EMPTY
  const outgoing = useStore(s => (s.view ? s.outbox[viewKey(s.view)] : undefined)) ?? EMPTY_OUT
  const outCount = outgoing.length
  const list = useMessages()
  const listState = useLive(list.state)
  const { older, newer } = listState
  const stale = useStore(s => (s.view ? s.stale[viewKey(s.view)] === true : false))
  const focus = useStore(s => (s.view ? s.focus[viewKey(s.view)] : undefined))
  const menuPings = useStore(allPings)
  const openSearch = useStore(s => s.openSearch)
  const searchOn = useStore(s => hostedViewSwitches(s).part('message_search') !== null)
  const dmSearch = useStore(s => s.view?.kind === 'dm' && sealedDm(s, s.view.dmId))
  const call = useStore(s => s.call)
  const listRef = useRef<HTMLDivElement>(null)
  const contentRef = useRef<HTMLDivElement>(null)
  const ownServer = useOwnServer(view?.kind === 'channel' ? view.server : null)

  const channel =
    view?.kind === 'channel' ? detail?.channels.find(c => c.id === view.channelId) : undefined
  const isVoice = channel?.kind === 'voice'
  const scope = view && !isVoice ? viewKey(view) : null
  const detached = newer.more
  const snapEdge = useScrollAnchor(listRef, messages[0]?.id, older.loading || newer.loading)
  const { divider: dividerIndex, banner: unread } = useLive(list.unread)
  useEffect(() => list.watchUnread(), [list])
  const notices = useChannelReplies(view?.kind === 'channel' ? view.channelId : undefined)
  const replies = useMemo(
    () => noticeGaps(messages, m => m.created_at, notices, older.more, detached),
    [messages, notices, older.more, detached]
  )
  const places = useMemo(() => {
    const breaks = new Set(replies.keys())
    breaks.add(dividerIndex)
    if (detached) breaks.add(messages.length)
    return messagePlaces(messages, breaks, outgoing)
  }, [messages, dividerIndex, detached, outgoing, replies])

  const scroll = useChatScroll({
    list: listRef,
    content: contentRef,
    scope,
    count: messages.length || replies.size,
    lastId: messages[messages.length - 1]?.id,
    stale,
    focus: focus !== undefined,
    detached,
    outCount,
    onBottom: () => {
      const last = messages[messages.length - 1]
      if (last) list.markRead(String(last.id))
    },
  })
  const positioned = scroll.positioned
  // The newest page is loading over a cached list or none: placeholders until it is placed.
  const loading = stale && !positioned
  // Reattempt a pending jump when the skeleton clears, even when a failed
  // refresh restores the exact same array of cached messages.
  const visibleMessages = loading ? EMPTY : messages
  useLoadedPeople(visibleMessages, me ? [me.username] : NO_NAMES)
  const fresh = newSince(messages, scroll.leftAt, me?.username)
  const newest = useMemo((): NewestRow | null => {
    const m = messages.findLast(m => !isNotice(m))
    if (!m) return null
    const own = m.author.username === me?.username
    return {
      key: m.id,
      author: personCalled(m.author.display_name, m.author.username, own),
      text: m.content,
      own,
    }
  }, [messages, me?.username])

  const flash = useFocusMessage(listRef, scope, focus, visibleMessages, scroll.settle)
  const threadScope = useStore(s => (s.panel?.kind === 'thread' ? `t${s.panel.root.id}` : null))
  useSelectionKeys(scope, [scope, threadScope], threadScope)
  const selecting = useStore(s => scope !== null && s.selection?.scope === scope)
  const wide = useMedia('(min-width: 768px)')
  useChatEscape({
    canMark: !guest,
    dismiss: () => list.dismissUnread(),
    markAll: () => p2pMarkAll?.(),
  })

  const otherBlocked = useStore(s => (dm ? s.blocked[dm.other.username] === true : false))
  const settings = useStore(s => s.settings)
  const dmCall =
    dm && call?.dmId === dm.id && (call.state === 'active' || call.from === me?.username)
  const callShare = useCallShare(dm?.id ?? -1)

  const onScroll = () => {
    scroll.onScroll()
    if (older.loading || newer.loading) snapEdge()
  }

  const flags = useRowFlags(useRows('main'))
  const { on: rowHandlers, forwardShown, editing } = useRowHandlers('main')
  const lightboxIds = useMemo(() => messages.map(m => m.id), [messages])
  const lightbox = useMemo(
    () => ({
      rows: () => ({ ids: lightboxIds, places }),
      forward: forwardShown,
    }),
    [lightboxIds, places, forwardShown]
  )

  const drop = useFileDrop({ off: !view || isVoice })

  return (
    <main
      ref={playsOn('route', scope ?? '')}
      className="relative flex h-full min-w-0 flex-1 flex-col bg-surface"
      data-share-drop-pane
      {...drop.handlers}
    >
      <PaneHeader menuPings={menuPings} onMenu={onMenu}>
        {view?.kind === 'channel' && (
          <ChannelTitle
            channel={channel}
            own={ownServer}
            restricted={!!channel?.restrict_view}
            slow={!isVoice && channel ? channel.slowmode_seconds : 0}
          />
        )}
        {dm && (
          <Row
            as="span"
            {...longPress((x, y) =>
              openActionMenu(x, y, { kind: 'dm', dm, where: 'header' }, {}, acct)
            )}
            gap="2xs"
            look="font-medium"
            place={dm.is_self ? 'grow basis-32' : 'grow basis-16'}
          >
            <DmPeer other={dm.other} />
            {!dm.is_self && <AccountTrustMark username={dm.other.username} />}
            {hostedDmSeal(dm.seal, settings).on && <StoredLock />}
            {dm.is_self && (
              <Surface
                as="span"
                pad="sm"
                inset="chip"
                tone="secondary"
                radius="full"
                text="xs"
                place="shrink-0"
              >
                yourself
              </Surface>
            )}
          </Row>
        )}
        <ViewActorTag header />
        <PaneActions
          scope={scope}
          inbox={!guest}
          calls={dm && !dm.is_self && !guest && !otherBlocked && <CallButtons dm={dm} />}
          search={
            ((view?.kind === 'channel' && !isVoice && searchOn) || dmSearch) && (
              <IconButton
                icon={Search}
                label="Search"
                onClick={() => openSearch()}
                size="lg"
                tone="inherit"
                place="@max-sm:hidden"
              />
            )
          }
          after={
            view?.kind === 'channel' && (
              <IconButton
                icon={Users}
                label="Members"
                onClick={onMembers}
                size="lg"
                tone="inherit"
                place="lg:hidden"
              />
            )
          }
        />
      </PaneHeader>
      {!shut && (isVoice || channel?.kind === 'forum') && <JoinBanner />}
      {view?.kind === 'channel' && channel?.kind === 'text' && !shut && (
        <FollowNotice channel={String(channel.id)} name={channel.name} />
      )}
      {view?.kind === 'channel' && channel?.kind === 'text' && !shut && (
        <TicketBar channel={String(channel.id)} restricted={!!channel.restrict_view} />
      )}
      {view?.kind === 'channel' &&
        channel?.kind === 'text' &&
        !shut &&
        !guest &&
        (!detail?.gate || detail.gate.state === 'in') && (
          <ServerCommands channel={String(channel.id)} server={view.server} />
        )}
      {dm && <DmTrustBanner dm={dm} />}
      {shut && view?.kind === 'channel' ? (
        <StaffShut channel={view.channelId} />
      ) : channel?.kind === 'forum' && view?.kind === 'channel' ? (
        <HostedForumView server={view.server} channelId={view.channelId} />
      ) : isVoice && view?.kind === 'channel' ? (
        <VoiceGrid
          key={`c${view.channelId}`}
          place={HostedServer.open(acct, view.server)}
          topicInHeader
          channel={String(view.channelId)}
        />
      ) : (
        <>
          {dm && dmCall && <DmCallStage place={HostedDm.open(acct, dm.id)} tall={callShare} />}
          {wide && <SelectionBar scope={scope} sheet={false} />}
          <BulkJobBar scope={scope} />
          <ChatWorkNotices server={view?.kind === 'channel' ? view.server : null} />
          <MessageList
            list={list}
            state={listState}
            newest={newest}
            draftKey={scope}
            listRef={listRef}
            contentRef={contentRef}
            onScroll={onScroll}
            loading={loading}
            positioned={positioned}
            ends={listEnds(messages)}
            banner={
              unread
                ? {
                    unread,
                    onJump: () => {
                      const line = listRef.current?.querySelector('[data-divider]')
                      if (dividerIndex >= 0 && line) line.scrollIntoView({ block: 'center' })
                      else list.toUnread()
                    },
                  }
                : null
            }
            fresh={fresh}
            toBottom={scroll.toBottom}
            beforePage={snapEdge}
            empty={
              !view ? (
                <Stack gap="md" align="center" justify="center" place="h-full">
                  <MessagesSquare size={40} className="text-on-surface-variant" />
                  <span className="text-on-surface-variant">Select a conversation</span>
                </Stack>
              ) : messages.length || replies.size ? null : dm?.is_self ? (
                <SelfDmEmpty />
              ) : (
                <EmptyConversation />
              )
            }
            lightbox={lightbox}
          >
            <BlockedList
              messages={messages}
              replies={replies}
              focusId={focus?.id ?? null}
              dividerAt={dividerIndex}
              divider={unreadDivider}
              row={(m, i) => (
                <ChatRow
                  scope={scope}
                  place={places[i]}
                  m={m}
                  {...flags.of(m)}
                  divider={i === dividerIndex}
                  flash={flash === m.id}
                  editing={editing(m)}
                  on={rowHandlers}
                />
              )}
              tail={lastShownAt => (
                <>
                  <NewerOnSight
                    list={list}
                    state={listState}
                    listRef={listRef}
                    positioned={positioned}
                    last={messages.at(-1)?.id}
                    beforePage={snapEdge}
                  />
                  {view && (
                    <OutboxRows
                      msgKey={viewKey(view)}
                      outgoing={outgoing}
                      places={places.slice(messages.length)}
                      dayAbove={lastShownAt}
                    />
                  )}
                </>
              )}
            />
          </MessageList>
          <ChatFoot scope={scope} sheet={selecting && !wide} />
        </>
      )}
      {scope && <OpenPins />}
      {scope && <ThreadsWindow />}
      {drop.note}
    </main>
  )
}
