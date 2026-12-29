'use client'

import { ChatFoot } from '../chat_foot'
import { PeerMesh } from '../mesh_peer'
import { JoinBanner } from '../onboarding_join'
import { personCalled } from '../../lib/names'
import { FORUMS_ENABLED } from '../../lib/forum/rules'
import { ForumView } from '../forum/view'
import { Button, IconButton } from '../controls'
import { identityScopeKey } from '../../lib/p2p/app/host'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useAccount, useStore } from '../../lib/client/react'

import { useState, useEffect, useMemo, useRef, type ReactNode, type RefObject } from 'react'
import { CircleAlert, History, X } from 'lucide-react'
import { noticeOpen } from '../../lib/home'
import { useHome } from '../../lib/home_store'
import { chatKey, chatScope, type P2pChat } from '../../lib/p2p/app'
import { STORAGE_FULL_TEXT, PEER_FULL_TEXT } from '../../lib/p2p/dm'
import { newSince } from '../../lib/lists'
import type { Message } from '../../lib/types'
import { P2pDm, P2pRoom } from '../../lib/place/place'
import { shownOf, type ShownRow } from '../../lib/place/shown'
import { PlaceProvider, useLive } from '../../lib/place/react'
import { messagesAt } from '../../lib/place/use_messages'
import { ChatEmpty, MessageList, listEnds, type NewestRow } from '../message_list'
import { PinsWindow } from '../pins'
import { useGate } from '../composer_gate'
import { GateNote } from '../gate_note'
import { composeAt } from '../../lib/place/use_composer'
import { ChatRow } from '../listed_row'
import { ListReactPicker } from '../list_picker'
import { useRowHandlers } from '../row_handlers'
import { useFileDrop } from '../file_drop'
import { useRowFlags } from '../row_flags'
import { rowsAt } from '../../lib/place/use_rows'
import { ThreadsWindow } from '../threads'
import { useChatScroll, useFocusMessage } from '../viewport_height'
import { groupPlaces, p2pCue } from '../../lib/message_groups'
import { noticeGaps } from '../../lib/only_you'
import { TimelineRows } from '../notice_timeline'
import { P2pBadge } from './p2p_badge'
import { Inset, Row, Surface } from '../layout'
import { playsOn } from '../../lib/motion/play'
import { SelectionBar, useChatEscape, useSelectionKeys } from '../selection'
import { useMedia } from '../context_menu'
import { threadScope } from '../../lib/p2p/app/store'
import { useRoomReplies } from './only_you'
import { RuleHiddenRow, RuleHideOffer, useRuleHidden, useSettled, useShown } from './rule_hide'

// The message list and composer of a P2P conversation, shared by direct messages and P2P server
// channels: what differs (the header, who may do what, names, mentions) comes in as props.

// The note at the top of a conversation. Once closed it stays closed for the account, in every
// tab.
function P2pIntroBody({ id, children }: { id: string; children: ReactNode }) {
  const acct = useAccount()
  const account = useP2p(s => s.account)
  const open = useHome(s => noticeOpen(s.owner, account, s.prefs, id))
  if (!open) return null
  return (
    <Inset pad="lg">
      <Surface
        data-p2p-intro
        pad="md"
        tone="plain"
        text="sm"
        ink="strong"
        look="@container border border-dashed border-tertiary bg-tertiary-container/40"
      >
        <Row gap="sm" lineGap="2xs" wrap>
          <P2pBadge />
          <p className="min-w-0 flex-1 wrap-anywhere @max-2xs:order-last @max-2xs:basis-full">
            {children}
          </p>
          <IconButton
            icon={X}
            label="Dismiss"
            tone="inherit"
            size="sm"
            onClick={() => acct.home.hideTip(id)}
            place="ml-auto"
          />
        </Row>
      </Surface>
    </Inset>
  )
}

// The row a jump focused (`focus`), flashed once it shows; the focus is cleared then.
export function useP2pFlash(
  listRef: RefObject<HTMLDivElement | null>,
  scope: string,
  focus: { id: string } | null,
  num: Map<string, number>,
  shared: Message[],
  settle: Parameters<typeof useFocusMessage>[4]
) {
  const identity = useP2pApp()!
  const { p2pDm } = identity

  const focusNum = focus ? (num.get(focus.id) ?? null) : null
  const focusObj = useMemo(
    () => (focus && focusNum !== null ? { id: focusNum, flash: true } : undefined),
    [focus, focusNum]
  )
  const flash = useFocusMessage(listRef, scope, focusObj, shared, settle)
  useEffect(() => {
    if (focus && focusNum !== null) p2pDm.clearFocus()
  }, [focus, focusNum])
  return flash
}

export interface ChatBodyProps {
  chat: P2pChat
  // The header row, and what goes between it and the list (call bars, the stage).
  header: ReactNode
  above?: ReactNode
  intro?: ReactNode
  peerFull: boolean
  gap: boolean
  online: boolean
  // What the gap note says while nobody who has older history is online.
  gapOffline: ReactNode
  // What it says with no messages: a title and a line under it.
  empty: { title: ReactNode; line: ReactNode }
  dataAttr: Record<string, string>
}

function OlderHistory(props: ChatBodyProps) {
  const { p2pDm } = useP2pApp()!
  const pulling = useP2p(s => s.pulling)
  const { chat } = props
  const gapNote = props.gap && !chat.more && (
    <Surface data-p2p-gap pad="lg" tone="plain" radius="none">
      <Row gap="sm" justify="center" wrap>
        <History size={14} className="text-on-surface-variant" />
        {props.online ? (
          <>
            <span className="text-xs text-on-surface-variant">
              Older messages are not on this device yet.
            </span>
            <Button onClick={p2pDm.loadOlderHistory} disabled={pulling}>
              {pulling ? 'Loading…' : 'Load older'}
            </Button>
          </>
        ) : (
          <span className="text-xs text-on-surface-variant">{props.gapOffline}</span>
        )}
      </Row>
    </Surface>
  )
  return gapNote || null
}

function ForumOrTimeline(props: ChatBodyProps) {
  const app = useP2pApp()!
  const { room, ch } = props.chat
  const forum = useP2p(s => s.servers[room]?.channels.find(c => c.id === ch)?.forum)
  const jump = useP2p(s => !!s.focus && s.focus.room === room)
  const scope = identityScopeKey(app.localId, chatScope(room, ch))
  const selecting = useStore(s => s.selection?.scope === scope)
  const [timeline, showTimeline] = useState<string | null>(null)
  useEffect(() => {
    if (jump) showTimeline(scope)
  }, [scope, jump])
  if (!forum || !ch) return <IdentityChatBody {...props} />
  if (jump || selecting || timeline === scope)
    return (
      <IdentityChatBody
        {...props}
        above={
          <>
            {props.above}
            <Row gap="sm">
              <Button disabled={selecting} onClick={() => showTimeline(null)}>
                Back to posts
              </Button>
            </Row>
          </>
        }
      />
    )
  // The ordinary chat scroller marks the channel read at the bottom. A reordered list of
  // filtered posts has no such position, so only the explicit Mark forum read does that here.
  return (
    <PlaceProvider place={P2pRoom.open(app, room)}>
      <main {...props.dataAttr} className="relative flex h-full min-w-0 flex-1 flex-col bg-surface">
        {props.header}
        {props.above}
        <JoinBanner />
        <ForumView
          key={scope}
          forum={{ ...forum, room, ch }}
          timeline={() => showTimeline(scope)}
          gap={<OlderHistory {...props} />}
        />
        <PinsWindow />
        <ThreadsWindow />
        <ListReactPicker />
      </main>
    </PlaceProvider>
  )
}

// Keep millisecond ordering within a second, including ties with local replies.
const rowTime = ({ p }: ShownRow) => p.ts / 1000

function IdentityChatBody(props: ChatBodyProps) {
  const identity = useP2pApp()!
  const { chat } = props
  const key = chatKey(chat)
  const me = useP2p(s => s.me)
  const focus = useP2p(s => (s.focus && s.focus.room === s.chat?.room ? s.focus : null))
  const storageFull = useP2p(s => s.storageFull)
  const listRef = useRef<HTMLDivElement>(null)
  const contentRef = useRef<HTMLDivElement>(null)

  const list = messagesAt(
    chat.ch ? P2pRoom.open(identity, chat.room) : P2pDm.open(identity, chat.room)
  )
  const listState = useLive(list.state)
  const scope = identityScopeKey(identity.localId, chatScope(chat.room, chat.ch))
  const place = chat.ch ? P2pRoom.open(identity, chat.room) : P2pDm.open(identity, chat.room)
  const { messages, rows, num } = useLive(shownOf(place))
  const notices = useRoomReplies(chat.room, chat.ch)
  const replies = useMemo(
    () => noticeGaps(rows, rowTime, notices, listState.older.more, listState.newer.more),
    [rows, notices, listState.older.more, listState.newer.more]
  )
  const shared = useMemo(
    () => rows.filter(r => !r.p.system && !r.p.removed && !r.p.slowHidden).map(r => r.m),
    [rows]
  )
  const openThread = useP2p(s =>
    s.thread ? identityScopeKey(identity.localId, threadScope(s.thread)) : null
  )
  useSelectionKeys(scope, [scope, openThread], openThread)
  const selecting = useStore(s => s.selection?.scope === scope)
  const wide = useMedia('(min-width: 768px)')
  useChatEscape({
    canMark: true,
    dismiss: () => list.dismissUnread(),
    markAll: () => identity.p2pMarkAll(),
  })
  const ruleHidden = useRuleHidden(identity, chat.room, chat.ch ?? null, messages, me)
  const ruleShown = useShown()
  const newestRow = useMemo((): NewestRow | null => {
    const r = rows.findLast(
      r =>
        !r.p.system &&
        !r.p.removed &&
        !r.p.slowHidden &&
        !(ruleHidden.has(r.p.id) && !ruleShown.has(r.p.id))
    )
    if (!r) return null
    const own = r.p.sender === me
    return {
      key: r.p.id,
      author: personCalled(r.m.author.display_name, r.m.author.username, own),
      text: r.p.fwd ? r.p.fwd.body : r.p.body,
      own,
    }
  }, [rows, me, ruleHidden, ruleShown])
  // A message isn't read out before the server's rules were asked about it.
  const newest = useSettled(newestRow, ruleHidden.settled)
  const flags = useRowFlags(rowsAt(place, 'main'))
  const { on, forwardShown, editing } = useRowHandlers('main', place)
  const drop = useFileDrop({ place })

  const lastNum = shared[shared.length - 1]?.id
  const ownCount = useMemo(() => messages.filter(m => m.sender === me).length, [messages, me])
  // The conversation opens or syncs with nothing loaded yet.
  const first = chat.loading === true && messages.length === 0
  const scroll = useChatScroll({
    list: listRef,
    content: contentRef,
    scope,
    count: shared.length || replies.size,
    lastId: lastNum,
    stale: first,
    focus: focus !== null,
    detached: false,
    outCount: ownCount,
    onBottom: () => {
      const last = messages.at(-1)
      if (last) list.markRead(last.id)
    },
  })
  const fresh = newSince(shared, scroll.leftAt, me ?? undefined)
  const flash = useP2pFlash(listRef, scope, focus, num, shared, scroll.settle)

  const { divider, banner } = useLive(list.unread)
  useEffect(() => list.watchUnread(), [list])
  const places = useMemo(
    () => groupPlaces(messages.map(p2pCue), new Set([divider, ...replies.keys()])),
    [messages, divider, replies]
  )
  const { shut } = useGate(composeAt(place, 'main'))
  const gapNote = props.gap && !chat.more && <OlderHistory {...props} />

  return (
    <PlaceProvider place={place}>
      <main
        ref={playsOn('route', key)}
        {...props.dataAttr}
        className="relative flex h-full min-w-0 flex-1 flex-col bg-surface"
        data-share-drop-pane
        {...drop.handlers}
      >
        {props.header}
        {props.above}
        {chat.ch && <RuleHideOffer room={chat.room} latest={messages.at(-1)?.id ?? null} />}
        {wide && <SelectionBar scope={scope} sheet={false} />}
        <MessageList
          list={list}
          state={listState}
          newest={newest}
          draftKey={chatKey(chat)}
          listRef={listRef}
          contentRef={contentRef}
          onScroll={scroll.onScroll}
          loading={first}
          positioned={scroll.positioned}
          ends={listEnds(messages)}
          banner={banner ? { unread: banner, onJump: list.toUnread } : null}
          fresh={fresh}
          toBottom={scroll.toBottom}
          intro={props.intro}
          empty={
            !chat.loading &&
            messages.length === 0 &&
            !replies.size && <ChatEmpty {...props.empty} />
          }
          lightbox={{
            rows: () => ({ ids: messages.map(p => p.id), places }),
            forward: forwardShown,
          }}
          head={gapNote}
        >
          <TimelineRows
            messages={rows}
            at={rowTime}
            keyOf={r => r.p.id}
            replies={replies}
            row={({ p, m }, i) =>
              ruleHidden.has(p.id) && !ruleShown.has(p.id) ? (
                <RuleHiddenRow onShow={() => ruleShown.show(p.id)} />
              ) : (
                <ChatRow
                  scope={scope}
                  place={places[i]}
                  m={m}
                  divider={i === divider}
                  flash={flash === m.id}
                  editing={editing(m, p.id)}
                  {...flags.of(m)}
                  on={on}
                />
              )
            }
          />
        </MessageList>
        {!shut && <PeerMesh key={scope} chat={chat} />}
        <ChatFoot scope={scope} sheet={selecting && !wide}>
          {!shut && (storageFull || props.peerFull) && (
            <GateNote data-p2p-full role="status">
              <CircleAlert size={16} className="shrink-0 text-error" aria-hidden />
              {storageFull ? STORAGE_FULL_TEXT : PEER_FULL_TEXT}
            </GateNote>
          )}
        </ChatFoot>
        <PinsWindow />
        <ThreadsWindow />
        <ListReactPicker />
        {drop.note}
      </main>
    </PlaceProvider>
  )
}

export const P2pIntro = withP2pIdentity(P2pIntroBody)
export const P2pChatBody = withP2pIdentity(FORUMS_ENABLED ? ForumOrTimeline : IdentityChatBody)
