'use client'

import { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowLeft,
  ChartColumn,
  MessageSquare,
  RefreshCw,
  Send,
  SmilePlus,
  Users,
} from 'lucide-react'
import type { Channel, Message, ServerDetail } from '../../lib/api/gen'
import { ask, asked, known, ops, sendTo, type Ask } from '../../lib/asks'
import { canOf, hostedMask, type ChannelCan } from '../../lib/channel_perms'
import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { fmtSize } from '../../lib/bytes'
import { limitsOf } from '../../lib/instance_limits'
import { cell } from '../../lib/place/live'
import { useLive } from '../../lib/place/react'
import { uploadLimit } from '../../lib/policy'
import { uploadFile, type RemoteFile } from '../../lib/remote/files'
import { watchRemote } from '../../lib/remote/stream'
import { remotePoll } from '../../lib/remote/polls'
import {
  channelsOf,
  countLabel,
  counts,
  historyHead,
  markRemoteRead,
  unreadThreads,
  type ChannelSummary,
  type CountedPlace,
} from '../../lib/remote/unread'
import { enterKey } from '../../lib/keys'
import type { LoadStatus, Pages, PagesSource } from '../../lib/load'
import { handleName, serverName } from '../../lib/names'
import {
  homeHost,
  joinDisabled,
  memberPage,
  membershipRevision,
  messagePage,
  remoteUsername,
  sendMessage,
  threadRoot,
  type Place,
} from '../../lib/remote/servers'
import { errorText, useStore } from '../../lib/store'
import { STAMP_MAX } from '../../lib/timestamps'
import { viewingKey, type ViewingTarget } from '../../lib/viewing'
import { Button, IconButton, Pill, Select, TextArea } from '../controls'
import { Covered } from '../covered'
import { EmojiPicker } from '../emoji_picker'
import { InstanceChip } from '../instance_badge'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAccountSource, useAction } from '../loaded'
import { Name, NameSelect } from '../name'
import { PollCard } from '../poll_card'
import { PollForm } from '../poll_dialog'
import { ShortTime } from '../timestamp'
import { FieldError, Masked, Note } from '../ui'
import { RemoteAttachment, RemotePendingFile } from './files'
import { FileAndVoiceButton } from '../voice_note/attach'
import { RemoteSearch } from './search'
import { RemoteVoice } from './voice'
import { RemoteTyping, useRemoteRoster, useRemoteTyping } from './typing'

// The relay only accepts an explicit subset of hosted operations. In particular, a remote
// channel or message id must never address the normal client's local cache, media or actions.
export function RemoteChat({
  place,
  current,
}: {
  place: CountedPlace
  current: (() => boolean) | null
}) {
  const disabled = useStore(joinDisabled)
  if (disabled) return <Note>{disabled}</Note>
  return (
    <CurrentMembership.Provider value={current}>
      <RemoteServer place={place} />
    </CurrentMembership.Provider>
  )
}

const CurrentMembership = createContext<(() => boolean) | null>(null)
const RefreshServer = createContext<(() => void) | null>(null)

// A failed initial request has no mounted timeline to receive a resync.
function useRetryOnReconnect(status: LoadStatus, refresh: () => void) {
  const account = useAccount()
  useEffect(() => {
    if (status !== 'failed') return
    return account.store.subscribe((now, before) => {
      if (now.wsStatus === 'green' && before.wsStatus !== 'green') refresh()
    })
  }, [account, status, refresh])
}

function RemoteServer({ place }: { place: CountedPlace }) {
  const { host, server } = place
  const connected = useStore(s => s.wsStatus === 'green')
  const [load, source] = useAccountSource(
    signal =>
      asked(ask.call(ops.remote_server, { path: { host, name: server }, signal }), detail => {
        if (detail.name !== server) throw new Error('The instance answered for a different server.')
        return detail
      }),
    [host, server]
  )
  useRetryOnReconnect(load.status, source.refresh)
  return (
    <Stack gap="md">
      <Row gap="sm" wrap>
        <Name of={serverName({ name: server }, false)} look="font-medium break-all" />
        <InstanceChip host={host} />
        <Button place="ml-auto" icon={RefreshCw} onClick={source.refresh}>
          Refresh server
        </Button>
      </Row>
      {!connected && <Note>Live updates paused. Refresh to check for new messages.</Note>}
      <RefreshServer.Provider value={source.refresh}>
        <Loaded load={load} what="the server">
          {detail => <ServerBody place={place} detail={detail} />}
        </Loaded>
      </RefreshServer.Provider>
    </Stack>
  )
}

export function ServerBody({ place, detail }: { place: CountedPlace; detail: ServerDetail }) {
  const account = useAccount()
  const byChannel = channelsOf(place)
  const channels = detail.channels.filter(c => c.kind === 'text')
  const [selected, setSelected] = useState<number | null>(null)
  const [members, setMembers] = useState(false)
  const channel = channels.find(c => c.id === selected) ?? channels[0]
  const current = channel && byChannel.get(channel.id)
  const can = channel && canOf(hostedMask(detail, channel.id, detail.my_perms, true))
  if (
    can &&
    (channel.text_only ||
      [detail, channel].some(place =>
        place.features?.some(choice => choice.key === 'attachments' && !choice.on)
      ))
  )
    can.attach = false
  const totals = countLabel(current)
  const listing = members && detail.members_visible
  return (
    <Stack gap="md">
      <RemoteVoice place={place} detail={detail} />
      <Row gap="sm" wrap>
        {channel && (
          <NameSelect
            className="min-w-0 flex-1 rounded-xl bg-surface-container-highest text-sm"
            aria-label="Channel"
            value={channel.id}
            onChange={e => {
              setSelected(Number(e.target.value))
              setMembers(false)
            }}
          >
            {channels.map(c => {
              const line = countLabel(byChannel.get(c.id))
              return (
                <option key={c.id} value={c.id}>
                  #{c.name}
                  {line && ' · '}
                  {line}
                </option>
              )
            })}
          </NameSelect>
        )}
        {totals && <Pill tone={counts(current).mentions ? 'danger' : 'primary'}>{totals}</Pill>}
        {detail.members_visible && (
          <Button
            icon={listing ? MessageSquare : Users}
            variant="tonal"
            onClick={() => setMembers(!listing)}
          >
            {listing ? 'Chat' : 'Members'}
          </Button>
        )}
      </Row>
      {listing ? (
        <MemberList place={place} channel={channels.find(c => !c.sensitive)?.id} />
      ) : !channel ? (
        <Note>No text channels are visible here.</Note>
      ) : (
        <VisibleChannel
          key={JSON.stringify([account.renderKey, place.host, place.server, channel.id])}
          place={place}
          channel={channel}
          activity={current}
          can={can}
        />
      )}
    </Stack>
  )
}

function VisibleChannel({
  place,
  channel,
  activity,
  can,
}: {
  place: Place
  channel: Channel
  activity?: ChannelSummary
  can: ChannelCan
}) {
  const { viewing, conn } = useAccount()
  const username = useStore(s => s.me?.username ?? null)
  const { id, name, sensitive } = channel
  const { host, server } = place
  const target = useMemo<ViewingTarget>(
    () => ({
      kind: 'channel',
      key: viewingKey(username, ['remote', host, server, id], conn),
      name,
      sensitive: !!sensitive,
    }),
    [username, conn, host, server, id, name, sensitive]
  )
  viewing.useViewing(s => s.revision)
  useEffect(() => () => viewing.leaveChannelVisit(target), [viewing, target])
  if (!viewing.canView(target))
    return (
      <Stack gap="sm" align="start">
        <Note>This channel is marked sensitive.</Note>
        <Button onClick={() => void viewing.requestViewing(target)}>Open channel</Button>
      </Stack>
    )
  return (
    <>
      <RemoteSearch place={place} channel={channel} />
      <Conversation host={host} channel={id} can={can} activity={activity} />
    </>
  )
}

function MemberList({ place, channel }: { place: Place; channel: number | undefined }) {
  const [load, source] = useAccountPages(
    (cursor, signal) => memberPage(place, cursor, signal),
    m => m.username,
    [place.host, place.server]
  )
  useRemoteRoster(place.host, place.server, channel, source.refresh)
  return (
    <Loaded load={load} what="members" empty="No visible members.">
      {pages => (
        <Stack gap="sm">
          {pages.items.map(m => (
            <Row gap="sm" key={m.username} wrap>
              <Name
                of={handleName(remoteUsername(m.username, place.host), false)}
                look="wrap-anywhere"
              />
              {m.online && <Pill tone="primary">Online</Pill>}
              {m.is_creator ? <Note>Owner</Note> : m.is_admin ? <Note>Admin</Note> : null}
            </Row>
          ))}
          <More pages={pages} label="Show more members" />
        </Stack>
      )}
    </Loaded>
  )
}

type ConversationProps = {
  host: string
  channel: number
  can: ChannelCan
  activity?: ChannelSummary
}

const newDraft = () => cell<{ text: string; file: RemoteFile | null }>({ text: '', file: null })

function Conversation(props: ConversationProps) {
  const [thread, setThread] = useState<Message | number | null>(null)
  const [pins, setPins] = useState(false)
  const [draft] = useState(newDraft)
  const threads = unreadThreads(props.activity)
  if (thread !== null)
    return (
      <Stack gap="xs">
        <Button icon={ArrowLeft} place="self-start" onClick={() => setThread(null)}>
          {pins ? 'Back to pinned messages' : 'Back to channel'}
        </Button>
        <Thread
          key={typeof thread === 'number' ? thread : thread.id}
          {...props}
          root={thread}
          open={setThread}
        />
      </Stack>
    )
  return (
    <Stack gap="xs">
      <Button aria-pressed={pins} place="self-start" onClick={() => setPins(!pins)}>
        {pins ? 'Back to messages' : 'Pinned messages'}
      </Button>
      {!pins && threads.length > 0 && (
        <Select
          label="Unread threads"
          labelShown={false}
          value=""
          onChange={e => {
            const selected = threads.find(t => t.root === Number(e.target.value))
            if (selected) setThread(selected.root)
          }}
        >
          <option value="" disabled>
            Unread threads ({threads.length})
          </option>
          {threads.map(t => (
            <option key={t.root} value={t.root}>
              Thread {t.root} · {countLabel(t)}
            </option>
          ))}
        </Select>
      )}
      <Timeline
        key={pins ? 'pins' : 'channel'}
        {...props}
        draft={draft}
        thread={null}
        pinned={pins}
        open={setThread}
      />
    </Stack>
  )
}

function Thread({
  root,
  ...props
}: ConversationProps & { root: Message | number; open: (m: Message) => void }) {
  const { host, channel } = props
  const [draft] = useState(newDraft)
  const [load, source] = useAccountSource(
    signal => (typeof root === 'number' ? threadRoot(host, channel, root, signal) : known(root)),
    [host, channel, root]
  )
  useRetryOnReconnect(load.status, source.refresh)
  return (
    <Loaded load={load} what="the original message">
      {post => (
        <>
          <Surface gap="xs" pad="sm" radius="lg">
            <MessageText host={host} message={post} />
          </Surface>
          <Timeline {...props} draft={draft} thread={post.id} pinned={false} />
        </>
      )}
    </Loaded>
  )
}

function Timeline({
  host,
  channel,
  can,
  activity,
  draft,
  thread,
  open,
  pinned,
}: ConversationProps & {
  draft: ReturnType<typeof newDraft>
  thread: number | null
  open: (m: Message) => void
  pinned: boolean
}) {
  const [load, source] = useAccountPages(
    (cursor, signal) => messagePage(host, channel, thread, cursor, signal, pinned),
    m => m.id,
    [host, channel, thread, pinned],
    { showEmpty: false, expiresAt: m => m.expires_at }
  )
  useRetryOnReconnect(load.status, source.refresh)
  return (
    <Stack gap="sm">
      <Loaded load={load} what="messages">
        {pages => (
          <Messages {...{ host, channel, can, activity, thread, pages, source, open, pinned }} />
        )}
      </Loaded>
      {!pinned && thread === null && <RemoteTyping host={host} channel={channel} />}
      {pinned ? null : can.send ? (
        <Composer
          {...{ host, channel, thread, source, draft }}
          attach={can.attach}
          polls={can.polls}
        />
      ) : (
        <Note>You can read this channel but cannot post here.</Note>
      )}
    </Stack>
  )
}

type Feed = {
  host: string
  activity?: ChannelSummary
  pinned: boolean
  can: ChannelCan
  thread: number | null
  source: PagesSource<Message>
  open: (message: Message) => void
}

// Watch the live edge itself. The page can be preloaded while its dialog,
// account or tab is in the background, or scrolled out of the viewport.
function useReadEdge(
  host: string,
  channel: number,
  thread: number | null,
  first: Message | undefined,
  readThrough: number
) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const current = useContext(CurrentMembership)
  const dialog = useStore(s => s.activeDialog)
  const edge = useRef<HTMLSpanElement>(null)
  const saved = useRef(0)
  useEffect(() => {
    const node = edge.current
    const through = historyHead(host, channel, first, thread)
    if (
      !node ||
      dialog?.kind !== 'remote_servers' ||
      !current ||
      session.aborted ||
      through === null ||
      through <= Math.max(readThrough, saved.current)
    )
      return
    let inView = false
    let busy = false
    const cancel = new AbortController()
    const visible = () =>
      !cancel.signal.aborted &&
      inView &&
      node.isConnected &&
      document.visibilityState === 'visible' &&
      document.hasFocus() &&
      client.shown() === account &&
      session === account.lifetime.sessionMark() &&
      account.store.getState().activeDialog === dialog &&
      !joinDisabled(account.store.getState()) &&
      current() &&
      historyHead(host, channel, first, thread) === through &&
      !node.closest('[inert], [aria-hidden="true"]')
    const read = () => {
      if (busy || saved.current >= through || !visible()) return
      busy = true
      void markRemoteRead(account, host, channel, through, visible, thread, cancel.signal)
        .then(ok => {
          if (!ok || cancel.signal.aborted || session.aborted) return
          saved.current = through
          membershipRevision(session).set(n => n + 1)
        })
        .catch(() => {
          // Leave the badge in place until the instance confirms a read.
        })
        .finally(() => {
          busy = false
        })
    }
    const observer = new IntersectionObserver(
      entries => {
        inView = (entries.at(-1)?.intersectionRatio ?? 0) > 0
        read()
      },
      { threshold: 0.5 }
    )
    observer.observe(node)
    window.addEventListener('focus', read)
    document.addEventListener('visibilitychange', read)
    const retry = account.time.every(60_000, read)
    return () => {
      cancel.abort()
      retry()
      observer.disconnect()
      window.removeEventListener('focus', read)
      document.removeEventListener('visibilitychange', read)
    }
  }, [account, session, host, channel, thread, first, readThrough, dialog, current])
  return edge
}

function Messages({ pages, channel, ...feed }: Feed & { channel: number; pages: Pages<Message> }) {
  const account = useAccount()
  const box = useRef<HTMLDivElement>(null)
  const [behind, setBehind] = useState(false)
  const { source, thread, activity } = feed
  const scope = thread === null ? activity : activity?.threads?.find(t => t.root === thread)
  const edge = useReadEdge(
    feed.host,
    channel,
    thread,
    feed.pinned || behind ? undefined : pages.items[0],
    scope?.read ?? 0
  )
  const refreshServer = useContext(RefreshServer)
  const live = useRef(false)
  useEffect(() => {
    live.current = !pages.loadingMore && (feed.pinned || pages.items.length <= 50)
  }, [pages, feed.pinned])
  useEffect(() => {
    // Refetch through the holder's ordinary history gate. Keep older pages
    // intact when the reader has scrolled away from the live edge.
    const refresh = (changed = false) => {
      if (
        live.current &&
        document.visibilityState === 'visible' &&
        box.current &&
        Math.abs(box.current.scrollTop) < 8
      ) {
        setBehind(false)
        source.refresh()
      } else if (changed) setBehind(true)
    }
    let pending: (() => void) | undefined
    let gap = false
    const session = account.lifetime.sessionMark()
    const stop = watchRemote(account, feed.host, channel, ev => {
      if (
        !ev ||
        typeof ev !== 'object' ||
        !('type' in ev) ||
        (ev.type !== 'changed' && ev.type !== 'resync')
      )
        return
      gap ||= ev.type === 'resync'
      pending ??= account.time.after(150, () => {
        pending = undefined
        if (session.aborted) return
        if (gap) {
          gap = false
          refreshServer?.()
        }
        refresh(true)
      })
    })
    // Older holders can still answer history without supporting realtime.
    const poll = () => refresh()
    const fallback = account.time.every(60_000, poll)
    document.addEventListener('visibilitychange', poll)
    return () => {
      stop()
      fallback()
      pending?.()
      document.removeEventListener('visibilitychange', poll)
    }
  }, [account, feed.host, channel, source, refreshServer])
  return (
    <>
      <div
        ref={box}
        className="flex max-h-96 min-h-24 flex-col-reverse overflow-y-auto overscroll-contain"
      >
        <Stack gap="sm" place="relative shrink-0" aria-label="Messages">
          <More pages={pages} label="Show earlier messages" />
          {!pages.items.length && (
            <Note>
              {feed.pinned
                ? 'No pinned messages.'
                : thread
                  ? 'No replies yet.'
                  : 'No messages yet.'}
            </Note>
          )}
          {[...pages.items].reverse().map(message => (
            <MessageRow key={message.id} message={message} {...feed} />
          ))}
          <span ref={edge} className="pointer-events-none absolute bottom-0 left-0 h-px w-px" />
        </Stack>
      </div>
      <Row gap="sm" justify="between" wrap>
        <Note>
          {feed.pinned ? 'Pinned messages' : thread ? 'Thread replies' : 'Channel messages'}
        </Note>
        <Button
          variant={behind ? 'tonal' : 'text'}
          icon={RefreshCw}
          onClick={() => {
            if (behind && box.current) box.current.scrollTop = 0
            setBehind(false)
            source.refresh()
          }}
        >
          {!behind
            ? 'Refresh'
            : feed.pinned
              ? 'Show updated pins'
              : thread
                ? 'Show latest replies'
                : 'Show latest messages'}
        </Button>
      </Row>
    </>
  )
}

export function MessageText({
  host,
  message,
  pollShown,
}: {
  host: string
  message: Message
  pollShown?: boolean
}) {
  const account = useAccount()
  const home = useStore(homeHost) || account.conn.host
  const me = useStore(s => s.me?.username)
  const by = remoteUsername(message.author.username, host)
  const own = by === me + '@' + home
  return (
    <Stack gap="2xs">
      <Row gap="xs" align="baseline" wrap>
        <Name as="strong" of={handleName(by, own)} look="text-sm wrap-anywhere" />
        {Math.abs(message.created_at) <= STAMP_MAX && (
          <ShortTime ts={message.created_at} className="text-xs text-on-surface-variant" />
        )}
        {message.edited_at !== null && (
          <span className="text-xs text-on-surface-variant">Edited</span>
        )}
      </Row>
      {message.content && !pollShown && (
        <Covered as="p" what="preview" look="wrap-anywhere whitespace-pre-wrap text-sm">
          <Masked own={own} text={message.content} />
        </Covered>
      )}
      {message.media && <RemoteAttachment host={host} message={message.id} media={message.media} />}
    </Stack>
  )
}

function MessageRow({
  host,
  message,
  can,
  thread,
  source,
  open,
  activity,
}: Feed & { message: Message }) {
  const account = useAccount()
  const confirm = useStore(s => s.askConfirm)
  const home = useStore(homeHost) || account.conn.host
  const username = useStore(s => s.me?.username)
  const [picker, setPicker] = useState<HTMLElement | null>(null)
  const [edit, setEdit] = useState<string | null>(null)
  const { run, busy, error } = useAction()
  const own = remoteUsername(message.author.username, host) === username + '@' + home
  const path = { host, id: message.id }
  const replies = activity?.threads?.find(t => t.root === message.id)
  const unread = countLabel(replies)
  const signal = account.lifetime.sessionMark()
  const poll = useMemo(
    () =>
      message.poll
        ? remotePoll(account, host, message, can, own, next => {
            source.change(items => items.map(m => (m.id === message.id ? { ...m, poll: next } : m)))
          })
        : null,
    [account, host, message, can, own, source]
  )
  const apply = <T,>(request: Ask<T>, done: (value: T) => void) => {
    if (signal.aborted) return
    void run(
      async () => {
        const value = await sendTo(account, request)
        if (!signal.aborted) done(value)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }
  const react = (emoji: string) => {
    const selected = message.reactions?.some(r => r.emoji === emoji && r.me)
    const args = { path: { ...path, emoji }, signal }
    apply(
      selected ? ask.call(ops.remote_unreact, args) : ask.call(ops.remote_react, args),
      source.refresh
    )
  }
  const save = () =>
    apply(ask.call(ops.remote_edit, { path, body: { content: edit }, signal }), next => {
      setEdit(null)
      source.change(items => items.map(m => (m.id === message.id ? next : m)))
    })
  const remove = () =>
    confirm({
      title: 'Delete message?',
      body: 'This removes the message for everyone in the server.',
      confirm: 'Delete',
      action: () =>
        apply(ask.call(ops.remote_delete, { path, signal }), () =>
          source.change(items => items.filter(m => m.id !== message.id))
        ),
    })
  return (
    <Surface as="article" gap="xs" pad="sm" radius="lg">
      <MessageText host={host} message={message} pollShown={!!poll} />
      {poll && <PollCard m={message} canVote={can.react} source={poll} />}
      {edit !== null ? (
        <>
          <TextArea
            label="Edit message"
            rows={2}
            value={edit}
            disabled={busy}
            onChange={e => setEdit(e.target.value)}
          />
          <Row gap="xs" justify="end">
            <Button disabled={busy} onClick={() => setEdit(null)}>
              Cancel
            </Button>
            <Button variant="filled" disabled={!edit.trim() || busy} onClick={save}>
              Save
            </Button>
          </Row>
        </>
      ) : (
        <Row gap="xs" wrap>
          {message.reactions?.map(r => (
            <Button
              key={r.emoji}
              variant={r.me ? 'tonal' : 'text'}
              aria-pressed={r.me}
              disabled={busy || (!can.react && !r.me)}
              onClick={() => react(r.emoji)}
            >
              {r.emoji} {r.count}
            </Button>
          ))}
          {can.react && (
            <IconButton
              icon={SmilePlus}
              label="Add reaction"
              disabled={busy}
              onClick={e => setPicker(e.currentTarget)}
            />
          )}
          {picker && (
            <EmojiPicker
              anchor={picker}
              label="Add reaction"
              onPick={react}
              onClose={() => setPicker(null)}
            />
          )}
          {thread === null &&
            message.kind === 'user' &&
            (message.reply_count > 0 || unread || (can.send && can.threads)) && (
              <Button disabled={busy} onClick={() => open(message)}>
                {message.reply_count
                  ? 'Replies (' + message.reply_count + ')'
                  : unread
                    ? 'Replies'
                    : 'Reply'}
                {unread && (
                  <Pill tone={counts(replies).mentions ? 'danger' : 'primary'}>{unread}</Pill>
                )}
              </Button>
            )}
          {own && message.kind === 'user' && (
            <Button disabled={busy} onClick={() => setEdit(message.content)}>
              Edit
            </Button>
          )}
          {can.pin && thread === null && message.kind === 'user' && (
            <Button
              disabled={busy}
              onClick={() =>
                apply(
                  message.pinned_at != null
                    ? ask.call(ops.remote_unpin, { path, signal })
                    : ask.call(ops.remote_pin, { path, signal }),
                  source.refresh
                )
              }
            >
              {message.pinned_at != null ? 'Unpin' : 'Pin'}
            </Button>
          )}
          {(own || can.manage) && (
            <Button variant="danger" disabled={busy} onClick={remove}>
              Delete
            </Button>
          )}
        </Row>
      )}
      <FieldError message={error} />
    </Surface>
  )
}

function Composer({
  host,
  channel,
  thread,
  source,
  draft,
  attach,
  polls,
}: {
  host: string
  channel: number
  thread: number | null
  source: PagesSource<Message>
  draft: ReturnType<typeof newDraft>
  attach: boolean
  polls: boolean
}) {
  const account = useAccount()
  const current = useContext(CurrentMembership)
  const session = account.lifetime.sessionMark()
  const typing = useRemoteTyping(host, channel, thread)
  const { text, file } = useLive(draft)
  const setFile = (file: RemoteFile | null) => draft.set(now => ({ ...now, file }))
  const [creatingPoll, setCreatingPoll] = useState(false)
  const enabled = useStore(s => s.settings.asset_uploads) && attach
  const max = useStore(s => uploadLimit(s, limitsOf(s.instance).upload_bytes))
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [host, channel, thread])
  const { run, busy, error } = useAction()
  const ready = !busy && (file ? enabled && file.file.size <= max : !!text.trim())
  const send = () => {
    if (!ready) return
    typing(false)
    const content = text.trim()
    void run(
      async () => {
        const ctrl = new AbortController()
        pending.current = ctrl
        const signal = AbortSignal.any([account.lifetime.sessionMark(), ctrl.signal])
        let receipt = file?.receipt
        if (file && !receipt) {
          receipt = await sendTo(account, uploadFile(host, channel, file.file, signal))
          if (signal.aborted) return
          setFile({ ...file, receipt })
        }
        const sent = await sendTo(
          account,
          sendMessage(host, channel, thread, content, signal, receipt)
        )
        if (signal.aborted) return
        draft.set({ text: '', file: null })
        source.change(items => [sent, ...items.filter(m => m.id !== sent.id)])
        source.refresh()
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }
  return (
    <Stack gap="xs" look="@container">
      {file && <RemotePendingFile selected={file} remove={() => setFile(null)} disabled={busy} />}
      {file && !enabled && <Note>Attachments are unavailable here. Remove the file to send.</Note>}
      {file && file.file.size > max && <Note>Choose a file no larger than {fmtSize(max)}.</Note>}
      <Row data-remote-controls="" gap="2xs" align="end" wrap>
        <Row gap="none" place="shrink-0" look="empty:hidden">
          {enabled && !file && (
            <FileAndVoiceButton
              key={JSON.stringify([account.renderKey, host, channel, thread])}
              remote
              disabled={busy}
              canRecord={enabled}
              maxBytes={max}
              select={([file]) => setFile({ file })}
              recorded={recording => {
                const s = account.store.getState()
                if (
                  session.aborted ||
                  (current && !current()) ||
                  joinDisabled(s) ||
                  !s.settings.asset_uploads ||
                  recording.size > uploadLimit(s, limitsOf(s.instance).upload_bytes)
                )
                  throw new Error('The remote draft is no longer available.')
                setFile({ file: recording })
              }}
            />
          )}
          {polls && !file && (
            <IconButton
              icon={ChartColumn}
              label="Create poll"
              disabled={busy}
              onClick={() => setCreatingPoll(true)}
            />
          )}
        </Row>
        <Stack gap="none" place="@max-sm:order-first @max-sm:w-full @sm:flex-1">
          <TextArea
            label={thread === null ? 'Message' : 'Reply'}
            value={text}
            rows={2}
            disabled={busy}
            onBlur={() => typing(false)}
            onChange={e => {
              const text = e.target.value
              draft.set(now => ({ ...now, text }))
              typing(!!text.trim())
            }}
            onKeyDown={e => {
              if (enterKey(e) && !e.shiftKey) {
                e.preventDefault()
                send()
              }
            }}
          />
        </Stack>
        <IconButton
          tone="filled"
          icon={Send}
          label="Send"
          place="ml-auto"
          disabled={!ready}
          onClick={send}
        />
      </Row>
      {polls && creatingPoll && (
        <PollForm
          stopped={joinDisabled(account.store.getState())}
          onClose={() => setCreatingPoll(false)}
          create={async poll => {
            if (busy) return 'Wait for the current message to finish sending.'
            const ctrl = new AbortController()
            pending.current = ctrl
            const signal = AbortSignal.any([account.lifetime.sessionMark(), ctrl.signal])
            const args = {
              path: { host, id: thread ?? channel },
              signal,
              body: { content: '', poll },
            }
            try {
              const request =
                thread === null ? ask.call(ops.remote_send, args) : ask.call(ops.remote_reply, args)
              const sent = await sendTo(account, request)
              if (!signal.aborted) {
                source.change(items => [sent, ...items.filter(m => m.id !== sent.id)])
                source.refresh()
              }
              return null
            } catch (e) {
              return errorText(e)
            }
          }}
        />
      )}
      <FieldError message={error} />
    </Stack>
  )
}
