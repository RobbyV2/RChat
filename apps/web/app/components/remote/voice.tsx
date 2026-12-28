'use client'

import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { Headphones, Mic, MicOff, PhoneOff, ScreenShare, ScreenShareOff, Video } from 'lucide-react'
import type { Channel, ServerDetail } from '../../lib/api/gen'
import { canOf, hostedMask } from '../../lib/channel_perms'
import { useAccount, useCallClaim } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import { remoteUsername, type Place } from '../../lib/remote/servers'
import { sendRemote, watchRemote } from '../../lib/remote/stream'
import {
  ADDRESS_NOTICE,
  RemoteVoiceSeat,
  voiceBlock,
  type VoiceRights,
} from '../../lib/remote/voice'
import { AUDIO_LEFT_OUT, canShareScreen } from '../../lib/screen'
import { useStore } from '../../lib/store'
import { viewingKey, type ViewingTarget } from '../../lib/viewing'
import { Preview as CameraPreview } from '../camera_preview'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name, NameSelect } from '../name'
import { CallCaptions, CaptionButton, CaptionLine, callCaptions } from '../transcription/live'
import { FieldError, Note } from '../ui'
import { VoicePlayers } from '../voice_playback'

type Props = { place: Place; detail: ServerDetail }

export function RemoteVoice({ place, detail }: Props) {
  const [selected, select] = useState<number | null>(null)
  const channels = detail.channels.filter(c => c.kind === 'voice')
  const channel = channels.find(c => c.id === selected) ?? channels[0]
  if (!channel || detail.name !== place.server) return null
  return (
    <Surface pad="sm" radius="lg" gap="sm">
      <Row gap="sm">
        <Headphones size={18} aria-hidden />
        <NameSelect
          aria-label="Voice channel"
          className="min-w-0 flex-1 rounded-xl bg-surface-container-highest text-sm"
          value={channel.id}
          onChange={e => select(Number(e.target.value))}
        >
          {channels.map(c => (
            <option key={c.id} value={c.id}>
              {c.name}
            </option>
          ))}
        </NameSelect>
      </Row>
      <Room place={place} detail={detail} channel={channel} />
    </Surface>
  )
}

function Room({ place, detail, channel }: Props & { channel: Channel }) {
  const { viewing, conn } = useAccount()
  const username = useStore(s => s.me?.username ?? null)
  const blocked = useStore(voiceBlock)
  const { host, server } = place
  const { id, name, sensitive } = channel
  const target = useMemo<ViewingTarget>(
    () => ({
      kind: 'channel',
      name,
      sensitive: !!sensitive,
      key: viewingKey(username, ['remote', host, server, id], conn),
    }),
    [username, conn, host, server, id, name, sensitive]
  )
  viewing.useViewing(s => s.revision)
  useEffect(() => () => viewing.leaveChannelVisit(target), [viewing, target])
  const can = canOf(hostedMask(detail, id, detail.my_perms, true))
  if (blocked) return <Note>{blocked}</Note>
  if (!can.connect) return <Note>You can’t join this voice channel.</Note>
  if (detail.features?.some(f => f.key === 'calls' && !f.on))
    return <Note>Calls are turned off in this server.</Note>
  if (!viewing.canView(target))
    return (
      <Stack gap="xs" align="start">
        <Note>This voice channel is marked sensitive.</Note>
        <Button onClick={() => void viewing.requestViewing(target)}>Open channel</Button>
      </Stack>
    )
  const features = [...(detail.features ?? []), ...(channel.features ?? [])]
  return (
    <Seat
      place={place}
      channel={id}
      speak={can.speak}
      video={can.video}
      camera={!features.some(f => f.key === 'video' && !f.on)}
      screen={!features.some(f => f.key === 'screen_share' && !f.on)}
    />
  )
}

function Seat({
  place: { host, server },
  channel,
  speak,
  video,
  camera,
  screen,
}: VoiceRights & {
  place: Place
  channel: number
}) {
  const account = useAccount()
  const cameras = useStore(s => camera && s.settings.video)
  const screens = useStore(s => screen && s.settings.screen_share)
  const seat = useMemo(
    () =>
      new RemoteVoiceSeat(
        account,
        { host, server, channel },
        {
          watch: heard => watchRemote(account, host, channel, heard),
          send: msg => sendRemote(account, host, channel, msg),
        }
      ),
    [account, host, server, channel]
  )
  useEffect(() => () => seat.dispose(), [seat])
  useEffect(
    () => seat.setRights({ speak, video, camera, screen }),
    [seat, speak, video, camera, screen]
  )
  const v = useSyncExternalStore(seat.view.subscribe, seat.view.get, seat.view.get)
  const quiet = seat.silenced(seat.me)
  const muted = v.audio.muted || quiet
  const { rtc } = seat
  const joined = v.status === 'joined'
  const claim = useCallClaim()
  const captions =
    claim?.account === account && claim.remoteVoice?.view === seat.view ? claim : null
  const view = useMemo(() => Symbol(), [])
  useEffect(() => () => rtc.show(view, null), [view, rtc])
  useEffect(() => {
    // RtcManager intersects these visible tiles with explicit watch choices.
    rtc.show(
      view,
      joined ? new Map(cameras ? v.users.map(name => [name, 'm'] as const) : []) : null
    )
  }, [view, rtc, joined, cameras, v.users])
  const transport = rtc.transport()
  const playback = joined && (
    <VoicePlayers devices={account.voiceDevices} audible={seat.audible()} />
  )
  return (
    <Stack gap="xs">
      {v.status === 'notice' && <Note>{ADDRESS_NOTICE}</Note>}
      <Row gap="xs" wrap>
        {joined ? (
          <>
            <Button icon={muted ? MicOff : Mic} disabled={quiet} onClick={() => seat.toggleMute()}>
              {quiet ? 'Listen only' : muted ? 'Unmute' : 'Mute'}
            </Button>
            <Button onClick={() => seat.toggleDeafen()}>
              {v.audio.deafened ? 'Turn sound on' : 'Deafen'}
            </Button>
            {captions && <CaptionButton claim={captions} large={false} />}
            {video && cameras && !quiet && (
              <Button icon={Video} onClick={() => void seat.camera()}>
                {rtc.videoTrack ? 'Camera off' : 'Camera on'}
              </Button>
            )}
            {video && screens && !quiet && canShareScreen() && (
              <Button
                icon={ScreenShare}
                aria-haspopup="dialog"
                disabled={v.choosing}
                onClick={() => seat.chooseShare()}
              >
                {rtc.sharing ? 'Change what you share' : 'Share screen'}
              </Button>
            )}
            {(rtc.sharing || v.choosing) && (
              <Button icon={ScreenShareOff} onClick={() => seat.stopShare()}>
                {rtc.sharing ? 'Stop sharing' : 'Cancel share'}
              </Button>
            )}
            {v.stage?.live && !v.stage.speakers.includes(seat.me) && (
              <Button onClick={() => seat.toggleHand()}>
                {v.stage.hands.includes(seat.me) ? 'Lower hand' : 'Raise hand'}
              </Button>
            )}
            {v.stage?.live && v.stage.speakers.includes(seat.me) && (
              <Button onClick={() => seat.stepDown()}>Step down</Button>
            )}
          </>
        ) : (
          <Button
            variant="tonal"
            icon={MicOff}
            disabled={v.status === 'joining'}
            onClick={() => void seat.join()}
          >
            {v.status === 'joining'
              ? 'Joining…'
              : v.status === 'notice'
                ? 'Join anyway'
                : 'Join muted'}
          </Button>
        )}
        {v.status !== 'idle' && (
          <Button icon={PhoneOff} onClick={() => seat.leave()}>
            {joined ? 'Leave voice' : 'Cancel'}
          </Button>
        )}
      </Row>
      <FieldError message={v.error} />
      {joined && (
        <>
          <Note>
            {v.relay ? 'Relay only' : 'Direct connections allowed'}
            {transport === 'sfu'
              ? ' · Using the host’s media server'
              : transport === 'hybrid'
                ? ' · Some participants use the host’s media server'
                : ''}{' '}
            · Leaving this view ends voice.
          </Note>
          <CameraPreview camera={rtc.cameraPreview} />
          {captions ? (
            <CallCaptions
              key={callCaptions(captions).id}
              claim={captions}
              seat={seat}
              host={host}
              deafened={v.audio.deafened}
            >
              {playback}
              <CaptionLine claim={captions} />
            </CallCaptions>
          ) : (
            playback
          )}
          {rtc.sharing && (
            <Note>
              {rtc.sharingAudio
                ? 'Sharing screen and audio'
                : rtc.audioNote
                  ? AUDIO_LEFT_OUT
                  : 'Sharing screen without audio'}
            </Note>
          )}
          {v.users.map(user => {
            const own = user === seat.me
            const silenced = seat.silenced(user)
            const peer = rtc.peer(user)
            const watch =
              !own && !silenced && cameras && peer?.camOn ? rtc.watchControl(user, 'camera') : null
            const share =
              !own && !silenced && screens && peer?.screenOn
                ? rtc.watchControl(user, 'screen')
                : null
            return (
              <Stack gap="xs" key={user}>
                <Row gap="xs" wrap>
                  <Name
                    of={handleName(remoteUsername(user, host), own)}
                    look="text-sm wrap-anywhere"
                  />
                  {own && <Note>You</Note>}
                  {(silenced || (own ? muted : peer?.muted)) && <Note>Muted</Note>}
                  {watch && (
                    <Button onClick={() => watch.set(!watch.watching)}>
                      {watch.watching ? 'Stop watching camera' : 'Watch camera'}
                    </Button>
                  )}
                  {share && (
                    <Button onClick={() => share.set(!share.watching)}>
                      {share.watching ? 'Stop watching screen' : 'Watch screen'}
                    </Button>
                  )}
                </Row>
                {share?.watching && peer?.screen && <LiveVideo stream={peer.screen} screen />}
                {watch?.watching && peer?.stream && <LiveVideo stream={peer.stream} />}
              </Stack>
            )
          })}
        </>
      )}
    </Stack>
  )
}

function LiveVideo({ stream, screen }: { stream: MediaStream; screen?: boolean }) {
  const ref = useRef<HTMLVideoElement>(null)
  useEffect(() => {
    const element = ref.current
    if (!element) return
    // Playback follows the chosen output, deafen and moderation through
    // VoicePlayers. Native video controls must not offer a second audio path.
    const show = () => {
      element.srcObject = new MediaStream(stream.getVideoTracks())
    }
    show()
    stream.addEventListener('addtrack', show)
    stream.addEventListener('removetrack', show)
    return () => {
      stream.removeEventListener('addtrack', show)
      stream.removeEventListener('removetrack', show)
      element.srcObject = null
    }
  }, [stream])
  return (
    <video
      ref={ref}
      autoPlay
      muted
      playsInline
      controls={screen}
      aria-label={screen ? 'Shared screen' : 'Camera'}
      className={
        screen
          ? 'max-h-96 w-full rounded-lg object-contain'
          : 'max-h-48 w-full rounded-lg object-contain'
      }
    />
  )
}
