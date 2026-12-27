'use client'
import { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import type { RoomChannel, RoomMessage, RoomView } from '../../lib/api/gen'
import { useAccount } from '../../lib/client/react'
import { roomOffer, type RoomDraft } from '../../lib/widget_join'
import { openRoomOffer } from '../../lib/client/peer_links'
import { p2pName, roomName } from '../../lib/names'
import { identityPerson } from '../../lib/people'
import { useStore } from '../../lib/store'
import { DeadlineMark, MessageTimerNote } from '../disappearing'
import {
  asVisitMessage,
  joinsVoice,
  readsHistory,
  roomMessageLink,
  sendsHere,
} from '../../lib/visit/room_visits'
import { RoomVoiceAudio, RoomVoicePanel } from './room_voice_panel'
import type { ViewPass } from '../../lib/viewing'
import { Button, TextArea } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useLoad, useAction } from '../loaded'
import { MarkdownMessage } from '../markdown_message'
import { Name } from '../name'
import { RoomRss } from '../profile_posts/channel_rss'
import { KeyAvatar } from '../p2p/key_avatar'
import { ShortTime } from '../timestamp'
import { Chips, Dialog, FieldError, Note } from '../ui'
import { notAName } from '../../lib/label'

export const VISIT_NOTE =
  'You are reading this P2P server from outside, through a device this site runs. Its members may see more.'
export const LIVE_ONLY_NOTE = 'This server shows visitors only what arrives while they are here.'

const LinkedMessage = createContext<string | null>(null)

function VisitRow({ message, num }: { message: RoomMessage; num: number }) {
  const row = useRef<HTMLElement>(null)
  const linked = useContext(LinkedMessage) === message.id
  useEffect(() => {
    if (linked) row.current?.scrollIntoView({ block: 'center' })
  }, [linked])
  const shown = useMemo(() => asVisitMessage(message, num), [message, num])
  const quote = message.reply_to
  return (
    <Row
      as="article"
      ref={row}
      id={'message-' + message.id}
      gap="sm"
      align="start"
      look={linked ? 'rounded-md ring-2 ring-primary' : undefined}
      data-visit-message={message.id}
    >
      <KeyAvatar person={identityPerson(message.author.id, 'widget')} size={36} />
      <Stack gap="2xs" place="min-w-0 flex-1">
        <Row gap="xs" align="baseline" wrap>
          <Name as="strong" of={p2pName(message.author.name)} look="min-w-0 truncate text-sm" />
          <ShortTime ts={message.created_at} className="text-xs text-on-surface-variant" />
          {message.expires_at != null && <DeadlineMark at={message.expires_at} />}
        </Row>
        {quote && (
          <Inset pad="sm" inset="sides" text="xs" look="border-l-2 border-outline break-words">
            {quote.author && (
              <>
                <Name of={p2pName(quote.author)} /> ·{' '}
              </>
            )}
            {quote.content ?? 'Original message was deleted'}
          </Inset>
        )}
        <MarkdownMessage message={shown} canRestorePreviews={false} />
      </Stack>
    </Row>
  )
}

function VisitMessages({
  id,
  channel,
  pass,
}: {
  id: string
  channel: RoomChannel
  pass: ViewPass
}) {
  const acct = useAccount()
  const load = useLoad(acct.rooms.page(pass, id, channel.id))
  const { busy, run: runAction } = useAction()
  const history = readsHistory(channel)
  return (
    <Loaded load={load} what="the messages" empty={history ? 'No messages yet.' : LIVE_ONLY_NOTE}>
      {page => (
        <Stack gap="md" data-visit-messages aria-label="Messages">
          {page.next && (
            <Button
              place="self-start"
              disabled={busy}
              busy={busy}
              onClick={() => {
                const before = page.next
                if (!before || busy) return
                void runAction(() => acct.rooms.older(id, channel.id, before), {
                  ignore: () => true,
                })
              }}
            >
              Show earlier messages
            </Button>
          )}
          {!history && <Note>{LIVE_ONLY_NOTE}</Note>}
          {history && !page.messages.length && <Note>No messages yet.</Note>}
          {page.messages.map((m, i) => (
            <VisitRow key={m.id} message={m} num={i + 1} />
          ))}
        </Stack>
      )}
    </Loaded>
  )
}

// A guest's text box in a channel where guests may send. The P2P server's members see the text
// under the guest's id, posted by the device this site runs.
function GuestComposer({ id, channel }: { id: string; channel: RoomChannel }) {
  const acct = useAccount()
  const [text, setText] = useState('')
  const { busy, error, run: runAction } = useAction()
  const send = () => {
    const content = text.trim()
    if (!content || busy) return
    void runAction(() => acct.rooms.post(id, channel.id, content).then(() => setText('')))
  }
  return (
    <Stack gap="xs" data-visit-composer>
      <Row gap="sm" align="end">
        <TextArea
          label={notAName(`Message #${channel.name} as a guest`)}
          labelShown={false}
          placeholder={`Message #${channel.name} as a guest`}
          rows={2}
          value={text}
          disabled={busy}
          onChange={e => setText(e.target.value)}
          onKeyDown={e => {
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault()
              send()
            }
          }}
        />
        <Button variant="filled" disabled={busy || !text.trim()} busy={busy} onClick={send}>
          Send
        </Button>
      </Row>
      <FieldError message={error} />
    </Stack>
  )
}

function VisitChannel({ id, channel }: { id: string; channel: RoomChannel }) {
  const acct = useAccount()
  const show = useStore(s => s.showRoomChannel)
  // Read again whenever a prompt was answered.
  acct.viewing.useViewing(s => s.revision)
  const pass = acct.rooms.pass(id, channel)
  if (!pass)
    return (
      <Stack gap="sm" align="start">
        <Note>This channel is marked sensitive.</Note>
        <Button onClick={() => show(channel)}>Open channel</Button>
      </Stack>
    )
  if (channel.kind === 'voice') return <VisitVoice id={id} channel={channel} />
  return (
    <Stack gap="md">
      <RoomRss publication={id} channel={channel} />
      <VisitMessages id={id} channel={channel} pass={pass} />
      {sendsHere(channel) && <MessageTimerNote timer={channel.disappear_seconds} />}
      {sendsHere(channel) && <GuestComposer id={id} channel={channel} />}
    </Stack>
  )
}

// A voice channel: a guest joins it here, while the server lets guests into it.
function VisitVoice({ id, channel }: { id: string; channel: RoomChannel }) {
  const acct = useAccount()
  const me = useStore(s => (s.me ? null : s.guestVoiceName))
  return (
    <RoomVoicePanel
      seat={acct.roomVoice}
      me={me}
      publication={id}
      ch={channel.id}
      can={me !== null && joinsVoice(channel)}
    />
  )
}

function VisitBody({ view, ch, want }: { view: RoomView; ch: string | null; want: string | null }) {
  const acct = useAccount()
  // Capture the fragment before the initial channel admission can normalize
  // the address. The row may mount much later, after an older page loads.
  const [jump, setJump] = useState(() =>
    typeof window === 'undefined'
      ? null
      : roomMessageLink(view.id, window.location.pathname, window.location.hash)
  )
  useEffect(() => {
    const read = () =>
      setJump(roomMessageLink(view.id, window.location.pathname, window.location.hash))
    window.addEventListener('hashchange', read)
    window.addEventListener('popstate', read)
    return () => {
      window.removeEventListener('hashchange', read)
      window.removeEventListener('popstate', read)
    }
  }, [view.id])
  useEffect(() => {
    if (jump && ch !== jump.channel && want !== jump.channel) setJump(null)
  }, [ch, want, jump])
  const show = useStore(s => s.showRoomChannel)
  const close = useStore(s => s.closeRoomVisit)
  const [draft, setDraft] = useState<RoomDraft | null>(null)
  const { busy, error, run } = useAction()
  useEffect(() => {
    if (acct.conn.origin === location.origin) return roomOffer(view.id, setDraft)
  }, [acct, view.id])
  const join = () => {
    if (!draft) return
    void run(async () => {
      if (await openRoomOffer(acct, view, draft)) close()
    })
  }
  useEffect(() => acct.rooms.seen(view), [acct, view])
  const wanted = want === null ? null : (view.channels.find(c => c.id === want) ?? null)
  useEffect(() => {
    if (want !== null) show(wanted)
  }, [want, wanted, show])
  const channel = view.channels.find(c => c.id === ch) ?? null
  return (
    <Stack gap="md" data-room-visit={view.id}>
      <Stack gap="2xs">
        <Name as="p" of={roomName(view.name)} look="truncate text-base font-medium" />
        {view.members !== null && (
          <Note>{view.members === 1 ? '1 member' : `${view.members} members`}</Note>
        )}
        <Note>{VISIT_NOTE}</Note>
        {draft && (
          <>
            <Button variant="filled" busy={busy} onClick={join}>
              Join with a P2P identity
            </Button>
            <FieldError message={error} />
          </>
        )}
      </Stack>
      {view.channels.length ? (
        <Chips
          label="Channels"
          value={channel?.id ?? ''}
          options={view.channels.map(c => ({
            value: c.id,
            label: c.kind === 'voice' ? c.name : `# ${c.name}`,
          }))}
          onChange={pick => show(view.channels.find(c => c.id === pick) ?? null)}
        />
      ) : (
        <Note>This server shows no channel to visitors.</Note>
      )}
      {channel && (
        <Surface tone="low" radius="lg" pad="md" gap="md">
          {channel.topic && <Note>{channel.topic}</Note>}
          <LinkedMessage.Provider value={jump?.channel === channel.id ? jump.id : null}>
            <VisitChannel key={channel.id} id={view.id} channel={channel} />
          </LinkedMessage.Provider>
        </Surface>
      )}
    </Stack>
  )
}

function RoomVisit({ id, ch, want }: { id: string; ch: string | null; want: string | null }) {
  const acct = useAccount()
  const close = useStore(s => s.closeRoomVisit)
  const load = useLoad(acct.rooms.room(id))
  // Closing the server leaves its voice.
  useEffect(() => () => acct.roomVoice.leave(), [acct, id])
  return (
    <Dialog title="Published P2P server" onClose={close} size="settings" full>
      <Loaded load={load} what="this server">
        {view => <VisitBody view={view} ch={ch} want={want} />}
      </Loaded>
      <RoomVoiceAudio seat={acct.roomVoice} />
    </Dialog>
  )
}

// A published P2P server read from outside, over the app, while one is open.
export function RoomVisitHost() {
  const acct = useAccount()
  const open = acct.rooms.useRooms(s => s.open)
  return open ? <RoomVisit key={open.id} id={open.id} ch={open.ch} want={open.want} /> : null
}
