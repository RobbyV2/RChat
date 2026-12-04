'use client'

import { ChannelOnlyYou } from './only_you'
import { isNotice } from '../lib/system_messages'
import { sealedDm } from '../lib/e2ee/search'
import { JoinBanner } from './onboarding_join'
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
import { Clock, Lock, Menu, MessagesSquare, NotebookPen, Search, Users } from 'lucide-react'
import { newSince } from '../lib/lists'
import { SELF_DM_TEXT, SELF_DM_TITLE } from '../lib/dm_list'
import { dayStarts } from '../lib/date_dividers'
import { escapeMarksRead } from '../lib/follow'
import { useLive } from '../lib/place/react'
import { slowTitle } from '../lib/slowmode'
import { openActionMenu } from '../lib/actions/menu'
import { HeaderMore } from './header_more'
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
import { ComposerStatus } from './typing_indicator'
import { Composer } from './composer'
import StatusClock from './status_clock'
import { InboxButton } from './inbox'
import { longPress, useMedia } from './context_menu'
import { ProfileButton } from './profile_card'
import { useCallShare, VoiceGrid } from './voice_grid'
import { FollowNotice } from './channel_follows'
import { TicketBar } from './tickets/bar'
import { ServerCommands } from './server_commands'
import { ChannelHeading } from './channel_topic'
import { CallButtons } from './call_buttons'
import { useChatScroll, useFocusMessage, useScrollAnchor } from './viewport_height'
import { useEscape, useOwnServer } from './ui'
import { showsUsername } from '../lib/display_name'
import { PingBadge, pingLabel } from './ping_badge'
import { groupPadCls } from './grouped_row'
import { QuickReactions, rowAt } from './reactions'
import { ReplyPreview } from './replies'
import { ForwardCard } from './forwards'
import { MessageList, NewerOnSight, type NewestRow } from './message_list'
import { AuthorRow, GroupedRow } from './message_row'
import { useFace } from '../lib/place/use_looks'
import { useRows } from '../lib/place/use_rows'
import { useLoadedPeople } from '../lib/place/use_looks'
import { useMessages } from '../lib/place/use_messages'
import { PinsButton, PinsWindow } from './pins'
import { ListedRow } from './listed_row'
import { HostedDm, HostedServer } from '../lib/place/place'
import { useRowHandlers } from './row_handlers'
import { useFileDrop } from './file_drop'
import { useRowFlags } from './row_flags'
import { ThreadsButton, ThreadsWindow } from './threads'
import { hostedDmSeal } from '../lib/sealing'
import { messagePlaces, type GroupPlace } from '../lib/message_groups'
import { BlockedList } from './blocking'
import { Row, Stack, Surface, Inset } from './layout'
import { BulkJobBar, SelectButton, Selectable, SelectionBar, useSelectionKeys } from './selection'
import { ChatWorkNotices } from './own_load'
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
        <Row gap="md" text="xs" look="msg-part font-medium">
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
              className={`shrink-0 text-xs ${failed ? 'text-error' : 'text-on-surface-variant'}`}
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

// Your DM with yourself while it is empty: what the space is for.
function SelfDmEmpty() {
  const me = useStore(s => s.me)
  return (
    <Surface tone="plain" radius="none" pad="xl" place="h-full" data-self-dm-empty>
      <Stack gap="md" align="center" justify="center" place="flex-1">
        {me ? (
          <span className="rounded-full ring-4 ring-secondary-container">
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
  useLoadedPeople(messages, me ? [me.username] : NO_NAMES)
  const askMarkAllRead = useStore(s => s.askMarkAllRead)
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
  const places = useMemo(
    () =>
      messagePlaces(
        messages,
        new Set(detached ? [dividerIndex, messages.length] : [dividerIndex]),
        outgoing
      ),
    [messages, dividerIndex, detached, outgoing]
  )

  const scroll = useChatScroll({
    list: listRef,
    content: contentRef,
    scope,
    count: messages.length,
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

  const flash = useFocusMessage(listRef, scope, focus, messages, scroll.settle)
  const threadScope = useStore(s => (s.panel?.kind === 'thread' ? `t${s.panel.root.id}` : null))
  useSelectionKeys(scope, [scope, threadScope], threadScope)
  const selecting = useStore(s => scope !== null && s.selection?.scope === scope)
  const wide = useMedia('(min-width: 768px)')
  useEscape(e => {
    if (acct.store.getState().selection) {
      acct.store.getState().exitSelection()
      return
    }
    if (guest || !escapeMarksRead(e)) return
    if (e.shiftKey) askMarkAllRead(p2pMarkAll?.())
    else list.dismissUnread()
  }, 'stage')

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

  const drop = useFileDrop({ off: !view || isVoice })

  return (
    <main
      ref={playsOn('route', scope ?? '')}
      className="relative flex h-full min-w-0 flex-1 flex-col bg-surface"
      data-share-drop-pane
      {...drop.handlers}
    >
      <Inset
        as="header"
        row
        pad="lg"
        inset="sides"
        gap="md"
        border="bottom"
        look="@container h-14"
        place="shrink-0"
      >
        <IconButton
          icon={Menu}
          label="Menu"
          tooltip={menuPings ? `Menu, ${pingLabel(menuPings)}` : 'Menu'}
          onClick={onMenu}
          size="lg"
          tone="inherit"
          place="relative md:hidden"
        >
          <PingBadge
            count={menuPings}
            className="absolute -top-1 -right-1.5 border-2 border-surface"
          />
        </IconButton>
        {view?.kind === 'channel' && (
          <ChannelHeading channel={channel} own={ownServer}>
            {channel?.restrict_view && (
              <span
                title="Private channel"
                aria-label="Private channel"
                role="img"
                className="flex shrink-0 text-on-surface-variant"
              >
                <Lock size={14} />
              </span>
            )}
            {!isVoice && channel && channel.slowmode_seconds > 0 && (
              <span
                title={slowTitle(channel.slowmode_seconds)}
                aria-label={slowTitle(channel.slowmode_seconds)}
                role="img"
                className="flex shrink-0 text-on-surface-variant"
              >
                <Clock size={16} />
              </span>
            )}
          </ChannelHeading>
        )}
        {dm && (
          <Row
            as="span"
            {...longPress((x, y) =>
              openActionMenu(x, y, { kind: 'dm', dm, where: 'header' }, {}, acct)
            )}
            gap="sm"
            look="font-medium"
            place="min-w-0"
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
        <Row gap="2xs" place="ml-auto shrink-0">
          {dm && !dm.is_self && !guest && !otherBlocked && <CallButtons dm={dm} />}
          <StatusClock timeCls="@max-lg:hidden" />
          {scope && <SelectButton scope={scope} narrowHidden />}
          {scope && <PinsButton narrowHidden />}
          {scope && <ThreadsButton narrowHidden />}
          {!guest && <InboxButton />}
          {view?.kind === 'channel' && !isVoice && searchOn && (
            <IconButton
              icon={Search}
              label="Search"
              onClick={() => openSearch()}
              size="lg"
              tone="inherit"
              place="@max-sm:hidden"
            />
          )}
          {dmSearch && (
            <IconButton
              icon={Search}
              label="Search"
              onClick={() => openSearch()}
              size="lg"
              tone="inherit"
              place="@max-sm:hidden"
            />
          )}
          <HeaderMore scope={scope} search={view?.kind === 'channel' && !isVoice && searchOn} />
          {view?.kind === 'channel' && (
            <IconButton
              icon={Users}
              label="Members"
              onClick={onMembers}
              size="lg"
              tone="inherit"
              place="lg:hidden"
            />
          )}
        </Row>
      </Inset>
      {view?.kind === 'channel' && channel?.kind === 'text' && !shut && (
        <FollowNotice channel={String(channel.id)} name={channel.name} />
      )}
      {view?.kind === 'channel' && channel?.kind === 'text' && !shut && (
        <TicketBar channel={String(channel.id)} restricted={!!channel.restrict_view} />
      )}
      {view?.kind === 'channel' && channel?.kind === 'text' && !shut && !guest && (
        <ServerCommands channel={String(channel.id)} server={view.server} />
      )}
      {dm && <DmTrustBanner dm={dm} />}
      {shut && view?.kind === 'channel' ? (
        <StaffShut channel={view.channelId} />
      ) : isVoice && view?.kind === 'channel' ? (
        <VoiceGrid
          key={`c${view.channelId}`}
          place={HostedServer.open(acct, view.server)}
          topicInHeader
          channel={String(view.channelId)}
        />
      ) : (
        <>
          {dm && dmCall && (
            <div
              className={`flex shrink-0 flex-col overflow-hidden ${
                callShare ? 'h-dvh-70' : 'h-dvh-45'
              }`}
            >
              <VoiceGrid key={`d${dm.id}`} place={HostedDm.open(acct, dm.id)} />
            </div>
          )}
          {wide && <SelectionBar scope={scope} sheet={false} />}
          <BulkJobBar scope={scope} />
          <ChatWorkNotices server={view?.kind === 'channel' ? view.server : null} />
          <MessageList
            list={list}
            state={listState}
            newest={newest}
            listRef={listRef}
            contentRef={contentRef}
            onScroll={onScroll}
            loading={loading}
            positioned={positioned}
            ends={
              messages.length
                ? { first: messages[0].id, last: messages[messages.length - 1].id }
                : null
            }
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
              ) : messages.length > 0 ? null : dm?.is_self ? (
                <SelfDmEmpty />
              ) : (
                <Surface tone="plain" radius="none" pad="xl" place="h-full">
                  <Stack gap="2xs" align="center" justify="center" place="flex-1">
                    <span className="text-center text-2xl font-semibold text-on-surface-variant opacity-70">
                      No messages here yet
                    </span>
                    <span className="text-center text-sm text-on-surface-variant opacity-70">
                      Be the first to say something.
                    </span>
                  </Stack>
                </Surface>
              )
            }
            lightbox={{
              rows: () => ({ ids: messages.map(m => m.id), places }),
              forward: forwardShown,
            }}
          >
            <BlockedList
              messages={messages}
              focusId={focus?.id ?? null}
              dividerAt={dividerIndex}
              divider={unreadDivider}
              row={(m, i) => (
                <Selectable m={m} scope={scope}>
                  <ListedRow
                    m={m}
                    first={places[i]?.first ?? true}
                    last={places[i]?.last ?? true}
                    {...flags.of(m)}
                    divider={i === dividerIndex}
                    flash={flash === m.id}
                    editing={editing(m)}
                    on={rowHandlers}
                  />
                </Selectable>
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
                  {view?.kind === 'channel' && <ChannelOnlyYou channelId={view.channelId} />}
                </>
              )}
            />
          </MessageList>
          <div className="relative shrink-0">
            <ComposerStatus />
            <JoinBanner />
            {selecting && !wide ? <SelectionBar scope={scope} sheet /> : <Composer />}
          </div>
        </>
      )}
      {scope && <OpenPins />}
      {scope && <ThreadsWindow />}
      {drop.note}
    </main>
  )
}
