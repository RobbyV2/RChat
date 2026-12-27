'use client'
import { guestCalled, handleName, personCalled } from '../lib/names'
import { Name } from '../components/name'
import { Button, IconButton, CheckRow, TextField } from '../components/controls'
import { asAccount } from '../lib/people'
import { useAccount } from '../lib/client/react'
import {
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type FormEvent,
} from 'react'
import { Reply } from 'lucide-react'
import { ClosedComposer } from '../components/composer_frame'
import { openActionMenu } from '../lib/actions/menu'
import { defineAction } from '../lib/actions/registry'
import { messagePlaces, type GroupPlace } from '../lib/message_groups'
import { isNotice } from '../lib/system_messages'
import { groupPadCls, gutterTimeCls } from '../components/grouped_row'
import { WidgetForwardAccess, WidgetLinkCards } from '../components/message_link_card'
import { FrameForwardPill } from '../components/forwards'
import { WidgetNotice } from '../components/widget_notice'
import { RevealChannelPreview } from '../components/preview_reveal'
import { frameCopyTarget } from '../lib/forward_viewing'
import { SpoilerLine } from '../components/replies'
import { snippetParts } from '../lib/replies'
import { plainStamps } from '../lib/timestamps'
import { ShortTime } from '../components/timestamp'
import { MarkdownMessage } from '../components/markdown_message'
import { ContextMenu, longPress } from '../components/context_menu'
import { LightboxList, MediaLightbox } from '../components/media_lightbox'
import { TextComposer } from '../components/text_composer'
import { UserAvatar } from '../components/user_avatar'
import { Grid, Row, Stack, Surface, Inset } from '../components/layout'
import { audibleStreams, guestLabel, isGuestName } from '../lib/guest_voice'
import { restoreStreamer } from '../lib/start'
import { SignInCheck } from '../components/trust/solve_progress'
import { errorText } from '../lib/store'
import { WidgetConnection } from '../lib/widget_connection'
import { WidgetJoin } from './quick_join'
import { WidgetForum } from './forum'
import { ViewingPrompt } from '../components/viewing_prompt'
import ExternalLinkDialog from '../components/external_link_dialog'
import { TalkButton, VoiceKeys } from '../components/voice_input'
import { VoicePlayers } from '../components/voice_playback'
import { GuestMic, RoomVoiceAudio, RoomVoicePanel } from '../components/visit/room_voice_panel'
import type { VoiceAct } from '../lib/voice_keys'
import {
  canView,
  cancelViewing,
  channelTarget,
  forgetViewing,
  leaveVisit,
  markPersonally,
  personallyMarked,
  needsWarning,
  requestViewing,
  useViewing,
} from '../lib/viewing'
import type { WidgetRoomMetadata } from '../lib/widgets'
import type { ForwardRef, Message } from '../lib/types'

function AccessForm({ client }: { client: WidgetConnection }) {
  const [choice, setChoice] = useState<'account' | 'grant' | null>(null)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault()
    const form = new FormData(e.currentTarget)
    setBusy(true)
    setError('')
    try {
      const password = String(form.get('password') ?? '')
      if (choice === 'account') await client.login(String(form.get('username') ?? ''), password)
      else await client.unlock(password)
      setChoice(null)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Surface tone="plain" radius="none" pad="sm" gap="2xs">
      <Row gap="2xs" align="stretch" wrap>
        {client.signedIn ? (
          <Button onClick={() => client.logout()}>Sign out</Button>
        ) : (
          <Button onClick={() => setChoice(choice === 'account' ? null : 'account')}>
            Sign in
          </Button>
        )}
        {client.mode === 'voice' && !client.room && !client.signedIn && (
          <Button onClick={() => setChoice(choice === 'grant' ? null : 'grant')}>
            Use server password
          </Button>
        )}
      </Row>
      {choice && (
        <form onSubmit={submit}>
          <Grid cols={1} gap="sm">
            {choice === 'account' && (
              <TextField
                name="username"
                autoComplete="username"
                label="Username"
                labelShown={false}
                placeholder="Username"
                required
              />
            )}
            <TextField
              name="password"
              type="password"
              autoComplete={choice === 'account' ? 'current-password' : 'off'}
              label="Password"
              labelShown={false}
              placeholder="Password"
              required
            />
            <Button variant="filled" size="md" type="submit" disabled={busy}>
              {choice === 'account' ? 'Sign in to widget' : 'Open room'}
            </Button>
            <SignInCheck origin={typeof window === 'undefined' ? '' : window.location.origin} />
          </Grid>
        </form>
      )}
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
    </Surface>
  )
}
function ChatRow({
  message,
  place,
  client,
  reply,
}: {
  message: Message
  place: GroupPlace
  client: WidgetConnection
  reply: (message: Message) => void
}) {
  const acct = useAccount()

  const sender = 'widget-author-' + message.id,
    time = 'widget-time-' + message.id
  const date = new Date(message.created_at * 1000)
  const canReply = client.canPost && message.kind === 'user'
  const forwardAccess = useContext(WidgetForwardAccess)
  const quoted = message.reply_to?.forward ? forwardAccess(message.reply_to.forward) : null
  const body = message.forward ? forwardAccess(message.forward) : null
  const owner = 'widget-message-' + message.id
  useEffect(() => {
    return () => {
      const state = acct.store.getState()
      if (state.contextMenu?.owner === owner) state.closeContextMenu()
    }
  }, [acct, canReply, owner])
  const pick = () => {
    const target = client.replyTarget(message.id)
    if (target) reply(target)
  }
  const open = (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      {
        kind: 'widget_message',
        canReply: () => !!client.replyTarget(message.id),
        reply: pick,
      },
      { owner },
      acct
    )
  if (isNotice(message)) return <WidgetNotice message={message} />
  return (
    <article
      {...(canReply ? longPress(open) : {})}
      data-mid={message.id}
      aria-labelledby={sender + ' ' + time}
      tabIndex={!place.first && !canReply ? 0 : undefined}
      className={
        'group widget-row break-words rounded hover:bg-surface-container-low ' +
        groupPadCls(place.first, place.last)
      }
    >
      {place.first ? (
        <div aria-hidden="true" data-author-avatar className="col-start-1 row-start-1">
          <UserAvatar person={asAccount(message.author, 'widget')} size={36} />
        </div>
      ) : (
        <div aria-hidden="true" data-group-time className="relative col-start-1 row-start-1">
          <ShortTime
            ts={message.created_at}
            className={
              gutterTimeCls +
              ' group-focus-visible:opacity-100 group-has-[:focus-visible]:opacity-100'
            }
          />
        </div>
      )}
      <div className="col-start-2 row-start-1 min-w-0">
        <div
          data-group-header={place.first ? '' : undefined}
          className={place.first ? 'widget-head' : 'sr-only'}
        >
          <Name
            as="strong"
            id={sender}
            of={personCalled(
              message.author.display_name,
              null,
              message.author.username === client.account
            )}
            look="min-w-0 max-w-full truncate text-sm"
          />
          <time
            id={time}
            className="text-xs text-on-surface-variant"
            dateTime={date.toISOString()}
            title={date.toLocaleString()}
          >
            {date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })}
          </time>
        </div>
        {message.reply_to && (
          <Inset
            pad="sm"
            inset="sides"
            text="xs"
            look="border-l-2 border-outline break-words"
            place="min-w-0"
          >
            {message.reply_to.author && (
              <>
                <Name
                  of={personCalled(
                    message.reply_to.author.display_name,
                    null,
                    message.reply_to.author.username === client.account
                  )}
                />{' '}
                ·{' '}
              </>
            )}
            {message.reply_to.deleted ? (
              'Original message was deleted'
            ) : quoted && !quoted.open ? (
              <>
                <span className="italic">Forwarded message</span>{' '}
                {quoted.target && <RevealChannelPreview target={quoted.target} />}
              </>
            ) : message.reply_to.content ? (
              <SpoilerLine
                key={JSON.stringify([client.account, message.reply_to.id])}
                parts={snippetParts(plainStamps(message.reply_to.content))}
                own={
                  !message.reply_to.forwarded &&
                  message.reply_to.author?.username === client.account
                }
              />
            ) : message.reply_to.has_media ? (
              'Attachment'
            ) : (
              'Reply'
            )}
          </Inset>
        )}
        {body && !body.open ? (
          <p className="text-sm text-on-surface-variant">
            <span className="italic">Forwarded message</span>{' '}
            {body.target && <RevealChannelPreview target={body.target} />}
          </p>
        ) : (
          <>
            <MarkdownMessage message={message} />
            {message.forward && <FrameForwardPill fwd={message.forward} />}
          </>
        )}
      </div>
      {canReply && (
        <IconButton
          icon={Reply}
          label="Reply"
          tone="primary"
          size="sm"
          type="button"
          onClick={pick}
          place="col-start-3 row-start-1"
        />
      )}
    </article>
  )
}

function WidgetChat({ client, rows }: { client: WidgetConnection; rows: Message[] }) {
  const [reply, setReply] = useState<Message | null>(null)
  const bottom = useRef<HTMLDivElement>(null)
  const draft = client.draft
  const groups = useMemo(() => messagePlaces(rows), [rows])
  const last = rows.at(-1)?.id
  useEffect(() => {
    bottom.current?.scrollIntoView({ block: 'nearest' })
  }, [last])
  return (
    <>
      <div className="min-h-16 min-w-0 flex-1 overflow-auto" aria-label="Messages">
        <Surface tone="plain" radius="none" pad="md">
          <WidgetForwardAccess.Provider value={fwd => copyAccess(fwd, client)}>
            <WidgetLinkCards.Provider value={client.linkCards}>
              <LightboxList
                rows={() => ({ ids: rows.map(m => m.id), places: groups })}
                forward={() => null}
              >
                {rows.map((message, i) => (
                  <ChatRow
                    key={message.id}
                    message={message}
                    place={groups[i]}
                    client={client}
                    reply={setReply}
                  />
                ))}
              </LightboxList>
            </WidgetLinkCards.Provider>
          </WidgetForwardAccess.Provider>
          <div ref={bottom} />
        </Surface>
      </div>
      {client.canRestoreDraft ? (
        <Surface tone="plain" radius="none" pad="sm">
          <Row gap="2xs" wrap place="min-w-0">
            <p className="w-full text-sm">
              {client.draftExpired ? 'Your sign-in expired.' : 'Your sign-in changed.'} Your unsent
              text is still here.
            </p>
            <Button type="button" onClick={() => client.recoverDraft(true)}>
              Restore draft
            </Button>
            <Button type="button" onClick={() => client.recoverDraft(false)}>
              Discard draft
            </Button>
          </Row>
        </Surface>
      ) : client.canPost ? (
        <TextComposer
          initialText={draft.text}
          slowUntil={client.slowUntil}
          showSlowWait
          onTextChange={value => {
            draft.text = value
          }}
          label={client.signedIn ? 'Message' : 'Message as a guest'}
          reply={
            reply
              ? personCalled(
                  reply.author.display_name,
                  null,
                  reply.author.username === client.account
                )
              : undefined
          }
          cancelReply={() => setReply(null)}
          send={async text => {
            await client.send(text, reply?.id)
            setReply(null)
          }}
        />
      ) : (
        <ClosedComposer>{client.heldNotice ?? 'Read-only chat'}</ClosedComposer>
      )}
    </>
  )
}

// The frame serves this origin even when the main app has selected another instance.
const frameInstance = () => ({ origin: location.origin, scoped: (key: string) => key })
const viewingTarget = (metadata: WidgetRoomMetadata, account: string | null) =>
  metadata.room_channel == null
    ? channelTarget(
        account,
        'instance',
        metadata.server,
        { id: metadata.channel_id, sensitive: metadata.sensitive },
        frameInstance()
      )
    : channelTarget(
        account,
        'p2p',
        `room:${metadata.server}`,
        { id: metadata.room_channel, sensitive: metadata.sensitive },
        frameInstance()
      )

const copyAccess = (fwd: ForwardRef, client: WidgetConnection) => {
  const target = client.metadata
    ? frameCopyTarget(fwd, client.metadata, client.account, frameInstance())
    : null
  return { open: !!client.metadata && (!target || !!canView(target)), target }
}

// The voice keys while the widget is in voice: mute and leave (it has no deafen or camera).
function WidgetVoiceKeys({ client }: { client: WidgetConnection }) {
  const act = useCallback(
    (): VoiceAct => (client.inVoice ? action => client.voiceAction(action) : null),
    [client]
  )
  return <VoiceKeys active={client.inVoice} act={act} devices={client.devices} />
}

export default function WidgetPage() {
  const [, redraw] = useReducer(n => n + 1, 0)
  const [client, setClient] = useState<WidgetConnection | null>(null)
  const prompted = useRef('')
  const revision = useViewing(s => s.revision)
  useEffect(
    () =>
      defineAction({
        id: 'widget_reply',
        title: 'Reply',
        icon: Reply,
        scope: 'message',
        targets: ['widget_message'],
        available: ({ target }) => target.kind === 'widget_message' && target.canReply(),
        run: ({ target }) => {
          if (target.kind === 'widget_message') target.reply()
        },
      }),
    []
  )
  useEffect(() => {
    const preview = window.frameElement
    if (!preview?.hasAttribute('data-preview-streamer')) {
      restoreStreamer()
      return
    }
    const sync = () =>
      document.body.classList.toggle(
        'streamer-mode',
        preview.getAttribute('data-preview-streamer') === 'on'
      )
    sync()
    const observer = new MutationObserver(sync)
    observer.observe(preview, { attributes: true, attributeFilter: ['data-preview-streamer'] })
    return () => observer.disconnect()
  }, [])
  useEffect(() => {
    const args = new URLSearchParams(location.search)
    const theme = args.get('theme')
    if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme
    const connection = new WidgetConnection(
      args.get('id') ?? '',
      redraw,
      (room, account) => !!canView(viewingTarget(room, account))
    )
    const unsubscribe = useViewing.subscribe((next, prior) => {
      if (next.revision !== prior.revision) connection.updateViewing()
    })
    setClient(connection)
    void connection.start()
    const end = () => {
      unsubscribe()
      connection.destroy()
      cancelViewing()
      leaveVisit()
    }
    window.addEventListener('storage', connection.syncLogin)
    window.addEventListener('pagehide', end)
    return () => {
      window.removeEventListener('storage', connection.syncLogin)
      window.removeEventListener('pagehide', end)
      end()
    }
  }, [])
  const metadata = client?.metadata
  const account = client?.account ?? null
  const target = useMemo(
    () => (metadata ? viewingTarget(metadata, account) : null),
    [metadata, account]
  )
  const gated = target !== null && !canView(target)
  // One-time openings end with the frame's identity; a revealed source room stays open with it.
  const roomKey = target?.key
  useEffect(() => leaveVisit(roomKey), [roomKey])
  useEffect(() => {
    if (!target) {
      prompted.current = ''
      cancelViewing()
    } else if (gated && prompted.current !== target.key) {
      prompted.current = target.key
      void requestViewing(target)
    }
  }, [target, gated, revision])
  const room = gated ? null : client?.room
  return (
    <main
      className="flex h-app min-w-0 flex-col overflow-y-auto bg-surface text-on-surface"
      aria-label="Channel widget"
    >
      {client && <WidgetVoiceKeys client={client} />}
      {room && client ? (
        <>
          <Surface
            as="header"
            tone="plain"
            radius="none"
            border="bottom"
            pad="md"
            inset="bar"
            place="shrink-0"
          >
            <Row gap="2xs" justify="between" wrap>
              <h1 className="min-w-0 break-words font-medium">
                {room.kind === 'text' ? '# ' : ''}
                {room.name}
              </h1>
              {client.mode !== 'read_link' && client.mode !== 'public_read' && !client.ofRoom && (
                <AccessForm client={client} />
              )}
            </Row>
          </Surface>
          <WidgetJoin
            key={JSON.stringify([client.account, room.server, room.channel_id, room.onboarding])}
            client={client}
            room={room}
          />
          {room.kind === 'forum' ? (
            <WidgetForum client={client} room={room} />
          ) : room.kind === 'text' ? (
            <WidgetChat key={target?.key} client={client} rows={room.messages} />
          ) : client.ofRoom ? (
            <Surface
              as="section"
              tone="plain"
              radius="none"
              pad="md"
              gap="md"
              align="start"
              place="min-h-0 flex-1 overflow-auto"
              aria-label="Voice room"
            >
              <RoomVoicePanel
                seat={client.roomVoice}
                me={client.name || null}
                publication={room.server}
                ch={room.room_channel ?? ''}
                can={room.participate && !client.hideSend && !!client.name}
              />
              <RoomVoiceAudio seat={client.roomVoice} />
            </Surface>
          ) : (
            <Surface
              as="section"
              tone="plain"
              radius="none"
              pad="md"
              gap="md"
              align="start"
              place="min-h-0 flex-1 overflow-auto"
              aria-label="Voice room"
            >
              <h2 className="text-sm font-medium">In voice</h2>
              <Stack as="ul" gap="2xs">
                {room.users.map(u => (
                  <li key={u} className="break-words">
                    <Name
                      of={
                        isGuestName(u)
                          ? guestCalled(guestLabel(u))
                          : handleName(u, u === client.name)
                      }
                    />
                    {u === client.name ? ' (you)' : ''}
                    {client.statusOf(u).map(text => ` · ${text}`)}
                  </li>
                ))}
              </Stack>
              {client.inVoice ? (
                <Row gap="sm" align="stretch" wrap>
                  {!client.userMuted && <TalkButton />}
                  <GuestMic
                    devices={client.devices}
                    muted={client.userMuted}
                    disabled={client.silenced.includes(client.name)}
                    toggle={() => client.mute()}
                  />
                  <Button onClick={() => client.leave()}>Leave voice</Button>
                </Row>
              ) : room.participate && !client.hideSend ? (
                <Button
                  variant="filled"
                  size="md"
                  disabled={!client.name || client.joining}
                  onClick={() => void client.join()}
                >
                  {client.joining ? 'Joining…' : 'Join voice'}
                </Button>
              ) : (
                <p className="text-sm text-on-surface-variant">
                  Voice participation is unavailable.
                </p>
              )}
              {client.inVoice && (
                <VoicePlayers
                  devices={client.devices}
                  audible={audibleStreams(client.rtc.remoteStreams(), client.silenced, false)}
                />
              )}
            </Surface>
          )}
        </>
      ) : gated && target ? (
        <Surface tone="plain" radius="none" pad="md">
          <p role="status">This channel is marked sensitive.</p>
          <Button place="self-start" onClick={() => void requestViewing(target)}>
            Open channel
          </Button>
          {client &&
            client.mode !== 'public_read' &&
            client.mode !== 'read_link' &&
            !client.ofRoom && <AccessForm client={client} />}
        </Surface>
      ) : (
        <Surface tone="plain" radius="none" pad="md">
          <p role="status">
            {client?.loaded
              ? (client.heldNotice ?? 'This widget is unavailable.')
              : 'Opening channel…'}
          </p>
          {client?.mode &&
            ['members', 'voice', 'public_chat'].includes(client.mode) &&
            !client.ofRoom && <AccessForm client={client} />}
        </Surface>
      )}
      {client?.error && room && (
        <Surface
          as="p"
          role="alert"
          tone="plain"
          radius="none"
          pad="md"
          inset="bar"
          place="shrink-0"
        >
          <span className="text-sm text-error">{client.error}</span>
        </Surface>
      )}
      {client && !client.storage && (
        <Surface as="p" tone="plain" radius="none" pad="md" inset="bar" place="shrink-0">
          <span className="text-xs text-on-surface-variant">
            This frame can remember you only while it is open.
          </span>
        </Surface>
      )}
      {target && (
        <Surface tone="plain" radius="none" border="top" pad="md" inset="bar" place="shrink-0">
          <details className="text-xs">
            <summary className="w-fit cursor-pointer text-on-surface-variant">
              Viewing options
            </summary>
            <CheckRow
              checked={personallyMarked(target)}
              onChange={on => {
                prompted.current = target.key
                markPersonally(target, on)
              }}
              label="Mark sensitive on this device"
              place="w-fit"
            />
            {room && needsWarning(target) && (
              <Button
                onClick={() => {
                  prompted.current = target.key
                  forgetViewing(target)
                }}
              >
                Hide channel
              </Button>
            )}
          </details>
        </Surface>
      )}
      <MediaLightbox />
      <ContextMenu />
      <ViewingPrompt />
      <ExternalLinkDialog />
    </main>
  )
}
