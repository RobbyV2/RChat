'use client'
import type { HostedDm, P2pDm } from '../lib/place/place'
import { useStore as useStageStore } from 'zustand'
import { tooltipText } from '../lib/controls'
import { allowsAlert, pingToast, resolve as resolveNotify } from '../lib/notify'
import { useDeviceMenu } from './voice_devices'
import { CallPlayback } from './voice_playback'
import {
  CallCaptions,
  CaptionButton,
  CaptionLine,
  StageCaptions,
  callCaptions,
} from './transcription/live'
import { CallCameraPreview } from './camera_preview'
import { RoomEventHeader } from './room/room_event_card'
import { HostedStageBar } from './room/hosted_stage_controls'
import { PeerStageBar } from './room/peer_stage'
import { useStageBox, VoicePages } from './voice_pages'
import dynamic from 'next/dynamic'
import type { Anchor } from './ui'
import { Covered } from './covered'
import { p2pName, roomName, serverName, labelWith, unnamed } from '../lib/names'
import { asAccount, shownUser } from '../lib/people'
import { personName, type NameValue } from '../lib/names'
import { Name, useNameLabels } from './name'
import { P2pProvider, useP2pApp, useP2p } from '../lib/client/p2p_react'

import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
  type RefObject,
} from 'react'
import {
  Hand,
  HeadphoneOff,
  Headphones,
  MessageCircle,
  Mic,
  MicOff,
  Monitor,
  MoreVertical,
  Phone,
  PhoneOff,
  Server,
  User,
  Signal,
  SignalLow,
  SignalMedium,
  Video,
  VideoOff,
  Volume2,
  Play,
  X,
  Eye,
  EyeOff,
  Pin,
  PinOff,
} from 'lucide-react'
import type { WatchControl } from '../lib/media_watch'
import { useDisplay } from '../lib/display_store'
import { claimApp, type CallClaim, type CallPlace } from '../lib/client/calls'
import { call as callFeature, type Call, type CallState } from '../lib/place/call'
import { stage as stageFeature, type Stage as StageOf, type StageState } from '../lib/place/stage'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { useLive } from '../lib/place/react'
import { client } from '../lib/client/client'
import { AccountProvider, useAccount, useCallClaim, useLiveSessions } from '../lib/client/react'
import { type P2pState } from '../lib/p2p/app'
import { pastFit, voiceNotice, type VoiceUser } from '../lib/p2p/voice'
import { displayName } from '../lib/p2p/contacts'
import { AccountLabel } from './instance_badge'
import { KeyAvatar, P2pBadge } from './p2p/p2p_badge'
import { userRefFor, useStore } from '../lib/store'
import { CallModeMark, CallNotices } from './e2ee/call_badge'
import { STAFF_MUTED, isGuestName } from '../lib/guest_voice'
import { useGuestMenu, useGuestMenuOpen, useRoomGuestMenu } from './guest_voice_menu'
import { bannerColor, cachedProfile, profileKey } from '../lib/profile'
import {
  TILE_GAP,
  autoFocus,
  endedShares,
  fitGrid,
  gridPages,
  keepFocus,
  lastSpeakers,
  screenKey,
  stageTiles,
  tileQuality,
  toggleFocus,
  type LinkQuality,
  type LiveShare,
} from '../lib/voice_layout'
import { keepPins, readPins, togglePin, writePins } from '../lib/tile_pins'
import { readLocal, writeLocal } from '../lib/settings'
import { CallShareSetup, ShareControl } from './screen_share'
import { CallStack, IncomingCard } from './call_card'
import { CallStatsWatch, ConnectionButton } from './call_details'
import { VOICE_STATUS_ON, voiceStatus, type VoiceStatus } from '../lib/voice_status'
import { useWindowFocused } from '../lib/window_focus'
import { VoiceStatusIcons } from './voice_status'
import type { UserRef } from '../lib/types'
import { UserAvatar } from './user_avatar'
import { ProfileButton } from './profile_card'
import { CallDuration, CallType, DirectBadge } from './call_buttons'
import { COARSE_QUERY, longPress, useMedia } from './context_menu'
import { openActionMenu } from '../lib/actions/menu'
import { Anchored, Dialog, Masked, useEscape, useOwn } from './ui'
import { Row, Stack, Surface, Inset } from './layout'
import { SettingNotes } from './settings_fields'
import { CameraViewSettings, PttStatus, TalkButton } from './voice_input'
import { ownsP2pServer } from '../lib/p2p/server/types'
import { ChannelTopic } from './channel_topic'
import { useNow, usePeerTimeoutEnds } from './timeout_dialog'
import {
  NO_CONNECT,
  NO_SPEAK,
  NO_VIDEO,
  TIMED_OUT_CAMERA,
  TIMED_OUT_MIC,
  TIMED_OUT_SHARE,
} from '../lib/timeouts'
import { useStable } from '../lib/stable_key'
import { time } from '../lib/platform/time'
import { instanceLocal, limitsFor } from '../lib/p2p/user_limits'
import type { Cancel } from '../lib/clock'
import type { Quality } from '../lib/sfu/client'
import { Button, CallButton, CardButton, Hotspot, IconButton, LinkButton, Pill } from './controls'
import { FUNCTIONAL } from '../lib/motion/functional'
import { plays, playsOnly } from '../lib/motion/play'

const VolumeOptions = dynamic(() => import('./voice_volume').then(module => module.VolumeOptions), {
  ssr: false,
})
const seenShares = new WeakMap<object, ReadonlySet<string>>()
// The shares automatic watching already started once, per account store.
const autoWatched = new WeakMap<object, Set<string>>()

export const contactNameOf = (s: P2pState, ik: string) => {
  const c = s.contacts.find(x => x.ik === ik)
  return c ? displayName(c) : 'Contact'
}

const IDLE_CALL = { get: () => null, subscribe: () => () => {} }

// The call or voice channel of the account around the component, as its place has it; null while
// it holds none.
function useCall(): { call: Call; state: CallState; claim: CallClaim } | null {
  const account = useAccount()
  const claim = useCallClaim()
  const here = claim?.account === account ? featureAt(callFeature, claim.place) : null
  const call = here && !isUnsupported(here) ? here : null
  const state = useLive(call?.state ?? IDLE_CALL)
  return claim && call && state ? { call, state, claim } : null
}

function useCallMedia() {
  const account = useAccount()
  const claim = useCallClaim()
  const kind = claim?.account === account ? claim.place.kind : null
  const voice = useStore(s => (kind === 'hostedServer' ? s.voice : null))
  const call = useStore(s => (kind === 'hostedDm' ? s.call : null))
  const roomCall = useP2p(s => (kind === 'p2pDm' ? s.call : null))
  const roomVoice = useP2p(s => (kind === 'p2pRoom' ? s.voice : null))
  const here = useCall()?.state
  return {
    voice,
    call,
    roomCall,
    roomVoice,
    p2pCall: call?.kind === 'p2p',
    connected: here?.connected ?? false,
    deafened: here?.deafened ?? false,
    muted: here?.muted ?? false,
    camera: here?.camera ?? false,
    quality: here?.quality ?? 'connecting',
    relay: here?.relay ?? false,
  }
}

// Whether a share is on in the P2P conversation's call, which then gets a taller stage.
export function useRoomCallShare(room: string) {
  const identity = useP2pApp()
  const callRtc = identity?.callRtc

  useStore(s => s.rtcTick)
  const c = useP2p(s => s.call)
  return c?.room === room && c.state === 'active' && !!callRtc?.anyShare()
}

// Whether a share is on in the DM call shown, which then gets a taller stage.
export function useCallShare(dmId: number) {
  const { rtc, files: p2p } = useAccount()
  useStore(s => s.rtcTick)
  const call = useStore(s => s.call)
  const voice = useStore(s => s.voice)
  if (voice || call?.dmId !== dmId) return false
  return call.kind === 'p2p' ? p2p.shareOn || p2p.remoteScreenOn : rtc.anyShare()
}

function VideoView({
  stream,
  hidden,
  mirror,
  contain,
  paused,
}: {
  stream: MediaStream
  hidden: boolean
  mirror: boolean
  contain: boolean
  // Holds the picture on its last frame.
  paused: boolean
}) {
  const ref = useRef<HTMLVideoElement>(null)
  useEffect(() => {
    const video = ref.current
    if (!video) return
    if (video.srcObject !== stream) video.srcObject = stream
    if (paused) video.pause()
    else if (video.paused) void video.play().catch(() => {})
  })
  return (
    <video
      ref={ref}
      autoPlay
      playsInline
      muted
      className={`absolute inset-0 h-full w-full ${contain ? 'object-contain' : 'object-cover'} ${
        hidden ? 'hidden' : ''
      } ${mirror ? '-scale-x-100' : ''}`}
    />
  )
}

function VoiceAudio() {
  const here = useCall()
  const timeouts = here?.state.timeouts ?? NO_TIMEOUTS
  const now = useNow(timeouts.some(t => t.until > time().now()))
  if (!here?.state.connected) return null
  const { state, call, claim } = here
  const running = timeouts.filter(t => t.until > now).map(t => t.who)
  return (
    <CallCaptions key={callCaptions(claim).id} claim={claim} call={call} deafened={state.deafened}>
      <CallPlayback
        place={claim.place}
        streams={call.streams()}
        silenced={[...state.silenced, ...running, ...state.hushedOthers]}
        deafened={state.deafened}
      />
    </CallCaptions>
  )
}

const NO_TIMEOUTS: readonly { who: string; until: number }[] = []

// Measures the connections of the call that holds the media.
function CallStats() {
  const here = useCall()
  return here ? <CallStatsWatch call={here.call} connected={here.state.connected} /> : null
}

interface TileData {
  key: string
  user: UserRef
  stream: MediaStream | null
  hasVideo: boolean
  status: VoiceStatus
  speaking: boolean
  ownCamera: boolean
  pending: boolean
  tint: string
  screen: boolean
  shareId: string | null
  watch?: WatchControl | null
  // A P2P contact (or this side of a P2P call): no instance profile to open.
  local?: boolean
  // In a P2P call, whether the tile is your own: people there go by their P2P identity.
  own?: boolean
  // The reader's own screen share, shown back to them.
  ownShare?: boolean
  // The person shares their screen (their own tile says so beside the name).
  sharing?: boolean
  // A still picture of a share the reader is not watching.
  picture?: string | null
  // A share that ended while the reader watched it.
  ended?: boolean
  // The tile that counts the people the stage leaves out.
  more?: number
}

const MORE_KEY = '\0more'

// How tall a tile of the strip beside a focused one is at most, in CSS pixels.
const STRIP_HEIGHT = 90

// How many people the stage shows: the cameras of the last speakers.
function useLastN() {
  const { conn } = useAccount()
  const me = useStore(s => s.me?.username ?? null)
  const info = useStore(s => s.instance)
  return useMemo(
    () => (me ? limitsFor(me, conn) : instanceLocal(info)).voice.lastN,
    [me, conn, info]
  )
}

function MoreTile({
  count,
  width,
  height,
  compact,
}: {
  count: number
  width?: number
  height?: number
  compact: boolean
}) {
  return (
    <div
      data-tile-more
      style={{ width, height }}
      className={`flex shrink-0 items-center justify-center rounded-xl bg-surface-container-high text-on-surface-variant select-none ${
        width === undefined && height === undefined
          ? compact
            ? 'aspect-video w-40 max-w-full'
            : 'h-full w-full'
          : ''
      }`}
    >
      <span className="text-lg font-semibold">{count} more</span>
    </div>
  )
}

export function LiveBadge({
  size = 'md',
  title = 'Sharing their screen',
}: {
  size?: 'sm' | 'md'
  title?: string
}) {
  return (
    <Inset
      {...tooltipText(title)}
      role="img"
      aria-label={title}
      as="span"
      row
      pad={size === 'sm' ? '2xs' : 'xs'}
      inset={size === 'sm' ? 'bar' : 'chip'}
      look={`rounded-sm bg-danger font-bold tracking-wide text-on-danger ${size === 'sm' ? 'text-3xs leading-3' : 'text-2xs leading-4'}`}
      place="shrink-0"
    >
      LIVE
    </Inset>
  )
}

function AvatarHidden({ size }: { size: number }) {
  return (
    <span
      style={{ width: size, height: size }}
      className="flex shrink-0 items-center justify-center rounded-full bg-surface-container-highest text-on-surface-variant"
    >
      <User size={Math.round(size * 0.55)} aria-hidden />
    </span>
  )
}

export function Tile({
  tile,
  server,
  focused,
  compact,
  width,
  height,
  onToggle,
  pinned,
  onTogglePin,
  playbackPlace,
  adding = false,
  onClose,
}: {
  tile: TileData
  playbackPlace?: CallPlace
  server: string | null
  focused: boolean
  compact: boolean
  width?: number
  height?: number
  onToggle: () => void
  pinned?: boolean
  onTogglePin?: () => void
  // The reader watches another stream already, so watching this one adds it.
  adding?: boolean
  // Closes the tile of a share that ended.
  onClose?: () => void
}) {
  const { user, stream, hasVideo, status, speaking, ownCamera, pending, tint, screen } = tile
  const isPinned = pinned === true
  const togglePinned = onTogglePin ?? (() => {})
  const hiddenCamera = useDisplay(s => ownCamera && !s.display.showOwnCamera)
  const mirror = useDisplay(s => ownCamera && s.display.mirrorOwnCamera)
  const changeDisplay = useDisplay(s => s.change)
  const streamer = useStore(s => s.streamer)
  const box = height ?? (compact ? STRIP_HEIGHT : 240)
  const small = box <= STRIP_HEIGHT
  const avatar = small ? 28 : Math.round(Math.max(40, Math.min(96, box * 0.3)))
  const mine = useOwn(user.username)
  const say = useNameLabels()
  const name = say(
    tile.local
      ? p2pName(user.display_name, tile.own)
      : personName(shownUser(user, null), tile.own ?? mine),
    'this person',
    true
  )
  const label = screen ? labelWith`${name}'s screen` : name
  const hostedMenu = useGuestMenu(tile.local || screen || pending ? null : server, user.username)
  const roomMenu = useRoomGuestMenu(user.username, !!tile.local && !screen && !pending)
  const menu = hostedMenu ?? roomMenu
  const menuOpen = useGuestMenuOpen(user.username)
  const [volumeAnchor, setVolumeAnchor] = useState<Anchor | null>(null)
  const volumeButton = useRef<HTMLButtonElement>(null)
  const [cameraAnchor, setCameraAnchor] = useState<Anchor | null>(null)
  const cameraButton = useRef<HTMLButtonElement>(null)
  const volumeLabel = screen ? 'Stream volume' : 'User volume'
  const watch = tile.watch
  const watchLabel = screen ? labelWith`Watch ${name}'s screen` : labelWith`Watch ${name}'s camera`
  const watchTitle = screen ? (adding ? 'Add stream' : 'Watch stream') : 'Watch camera'
  const windowFocused = useWindowFocused()
  const previewPaused = !!tile.ownShare && hasVideo && !windowFocused
  const showAt = playbackPlace
    ? (x: number, y: number) => setVolumeAnchor({ point: { x, y }, from: volumeButton.current })
    : null
  const contextAction = ownCamera
    ? (x: number, y: number) => setCameraAnchor({ point: { x, y }, from: cameraButton.current })
    : (menu ?? showAt)
  return (
    <div
      ref={plays('call.tile')}
      {...(contextAction ? longPress(contextAction) : {})}
      onDoubleClick={() => {
        if (watch && !watch.watching) watch.set(true)
      }}
      style={{
        width,
        height,
        background:
          hasVideo || screen
            ? undefined
            : `color-mix(in srgb, ${tint} 34%, var(--color-surface-container))`,
      }}
      className={`group/tile relative isolate flex shrink-0 items-center justify-center overflow-hidden rounded-xl select-none ${
        screen ? 'bg-black ring-1 ring-white/10 ring-inset' : 'bg-surface-container'
      } ${
        width === undefined && height === undefined
          ? compact
            ? 'aspect-video w-40 max-w-full'
            : 'h-full w-full'
          : ''
      }`}
    >
      {stream && !hiddenCamera && (
        <VideoView
          stream={stream}
          hidden={!hasVideo}
          mirror={mirror}
          contain={focused || screen}
          paused={previewPaused}
        />
      )}
      {previewPaused && (
        <Surface
          data-share-paused
          tone="plain"
          pad={compact ? 'xs' : 'md'}
          gap="2xs"
          align="center"
          justify="center"
          radius="none"
          look="bg-scrim/70 text-center text-white"
          place="pointer-events-none absolute inset-0"
        >
          <span className={compact ? 'text-2xs' : 'text-sm font-medium'}>
            {compact ? 'Preview paused' : 'Preview paused to save resources'}
          </span>
          {!compact && <span className="text-xs opacity-80">Your stream is still live</span>}
        </Surface>
      )}
      {screen && !tile.ended && !small && (
        <span className="pointer-events-none absolute top-1.5 left-1.5 z-raised">
          <LiveBadge />
        </span>
      )}
      {!hasVideo && !screen && !watch && (
        <span className="relative flex rounded-full">
          {(pending || speaking) && (
            <span
              aria-hidden
              className={`absolute -inset-1 rounded-full ${
                pending
                  ? `border-2 border-on-surface/40 ${FUNCTIONAL.ring}`
                  : 'ring-3 ring-status-green'
              }`}
            />
          )}
          {streamer ? (
            <AvatarHidden size={avatar} />
          ) : tile.local ? (
            <KeyAvatar person={shownUser(user, null)} size={avatar} animate={speaking} />
          ) : (
            <UserAvatar person={shownUser(user, null)} size={avatar} animate={speaking} />
          )}
        </span>
      )}
      {speaking && !screen && (
        <span
          aria-hidden
          className={`pointer-events-none absolute inset-0 rounded-xl inset-ring-3 inset-ring-status-green ${FUNCTIONAL.speak}`}
        />
      )}
      <Hotspot
        data-tile={tile.key}
        onClick={onToggle}
        tint
        label={focused ? labelWith`Back to grid from ${label}` : labelWith`Focus ${label}`}
        tooltip={focused ? 'Back to grid' : 'Focus'}
        pressed={focused}
      />
      {hiddenCamera &&
        (small ? (
          <IconButton
            icon={Eye}
            label="Show my camera to me"
            tone="overlay"
            place="relative"
            onClick={() => changeDisplay({ showOwnCamera: true })}
          />
        ) : (
          <Stack gap="xs" align="center" place="relative pointer-events-none">
            <span className="text-sm text-on-surface-variant">Camera hidden</span>
            <Button
              variant="tonal"
              size="sm"
              icon={Eye}
              place="pointer-events-auto"
              onClick={() => changeDisplay({ showOwnCamera: true })}
            >
              Show my camera
            </Button>
          </Stack>
        ))}
      {watch && !watch.watching && tile.picture && (
        <img
          data-share-picture
          src={tile.picture}
          alt=""
          className="pointer-events-none absolute inset-0 h-full w-full object-contain opacity-60"
        />
      )}
      {watch &&
        !watch.watching &&
        (small ? (
          <IconButton
            data-watch-source
            icon={Play}
            tone="tonal"
            label={watchLabel}
            tooltip={watchTitle}
            place="relative"
            onClick={() => watch.set(true)}
          />
        ) : (
          <Button
            data-watch-source
            variant="tonal"
            icon={Play}
            label={watchLabel}
            place="relative"
            onClick={() => watch.set(true)}
          >
            {watchTitle}
          </Button>
        ))}
      {tile.ended && (
        <Stack gap="xs" align="center" place="relative" data-share-ended>
          <span className={`text-on-surface-variant ${small ? 'text-2xs' : 'text-sm'}`}>
            Stream ended
          </span>
          {onClose && !small && (
            <Button variant="tonal" size="sm" onClick={onClose}>
              Close
            </Button>
          )}
        </Stack>
      )}
      {(() => {
        const opens = !tile.local && !isGuestName(user.username)
        const chip = (
          <Surface
            as="span"
            row
            pad={small ? 'xs' : 'sm'}
            inset="chip"
            gap="2xs"
            tone="plain"
            radius="md"
            look={`bg-scrim/70 font-medium text-white ${opens ? 'hover:bg-scrim/85' : ''} ${small ? 'text-2xs' : 'text-xs'}`}
          >
            {screen ? (
              <Monitor size={small ? 11 : 13} className="shrink-0" aria-hidden />
            ) : (
              <VoiceStatusIcons
                status={status}
                self={tile.own ?? mine}
                size={small ? 10 : 12}
                variant="tile"
              />
            )}
            {tile.local ? (
              <Name of={p2pName(user.display_name, tile.own)} look="truncate" />
            ) : (
              <Name
                of={personName(shownUser(user, null), tile.own)}
                withUsername
                fit
                look="truncate"
              />
            )}
            {(screen ? small && !tile.ended : tile.sharing) && (
              <LiveBadge
                size="sm"
                title={(tile.own ?? mine) ? "You're sharing your screen" : 'Sharing their screen'}
              />
            )}
            {pending && <span className="shrink-0 opacity-75">Ringing…</span>}
            {status.forced === 'staff' && !screen && !small && (
              <span className="shrink-0 opacity-75">{STAFF_MUTED}</span>
            )}
          </Surface>
        )
        return (
          <Row
            as="span"
            gap="none"
            place={
              small
                ? 'pointer-events-none absolute inset-x-1 bottom-1'
                : 'pointer-events-none absolute inset-x-1.5 bottom-1.5'
            }
          >
            {opens ? (
              <ProfileButton
                user={user}
                server={server}
                title="View profile"
                place="pointer-events-auto"
              >
                {chip}
              </ProfileButton>
            ) : (
              chip
            )}
          </Row>
        )
      })()}
      <Row
        gap="2xs"
        justify="end"
        place={
          small
            ? 'pointer-events-none absolute inset-x-1 top-1'
            : 'pointer-events-none absolute inset-x-1.5 top-1.5'
        }
        look="*:pointer-events-auto"
      >
        <IconButton
          icon={pinned ? PinOff : Pin}
          label={isPinned ? labelWith`Unpin ${name}` : labelWith`Pin ${name}`}
          tooltip={isPinned ? 'Unpin tile' : 'Pin tile'}
          size={compact ? 'xs' : 'sm'}
          tone="overlay"
          place={`${small ? 'mr-auto ' : ''}opacity-0 group-focus-within/tile:opacity-100 group-hover/tile:opacity-100 pointer-coarse:opacity-100`}
          pressed={isPinned}
          onClick={togglePinned}
        />
        {ownCamera && (
          <IconButton
            ref={cameraButton}
            icon={MoreVertical}
            label="Camera view options"
            aria-haspopup="dialog"
            aria-expanded={cameraAnchor !== null}
            size={compact ? 'xs' : 'sm'}
            tone="overlay"
            onClick={() => setCameraAnchor({ el: cameraButton, side: 'bottom', align: 'end' })}
          />
        )}
        {watch?.watching && (
          <IconButton
            icon={EyeOff}
            label={
              screen
                ? labelWith`Stop watching ${name}'s screen`
                : labelWith`Stop watching ${name}'s camera`
            }
            tooltip="Stop watching"
            size={compact ? 'xs' : 'sm'}
            tone="overlay"
            onClick={() => watch.set(false)}
          />
        )}
        {playbackPlace && (
          <IconButton
            ref={volumeButton}
            icon={Volume2}
            label={
              screen ? labelWith`Stream volume for ${name}` : labelWith`User volume for ${name}`
            }
            tooltip={volumeLabel}
            aria-haspopup="dialog"
            aria-expanded={volumeAnchor !== null}
            size={compact ? 'xs' : 'sm'}
            tone="overlay"
            place="opacity-0 group-focus-within/tile:opacity-100 group-hover/tile:opacity-100 pointer-coarse:opacity-100"
            onClick={() => setVolumeAnchor({ el: volumeButton, side: 'bottom', align: 'end' })}
          />
        )}
        {menu && (
          <IconButton
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={e => {
              const r = e.currentTarget.getBoundingClientRect()
              menu(r.right, r.bottom + 4)
            }}
            icon={MoreVertical}
            label={labelWith`More for ${name}`}
            tooltip="More"
            tone="overlay"
            size={compact ? 'xs' : 'sm'}
          />
        )}
        {tile.ended && onClose && small && (
          <IconButton icon={X} label="Close" size="xs" tone="overlay" onClick={onClose} />
        )}
      </Row>
      {playbackPlace && volumeAnchor && (
        <VolumeOptions
          place={playbackPlace}
          person={user.username}
          kind={screen ? 'screen' : 'voice'}
          anchor={volumeAnchor}
          onClose={() => setVolumeAnchor(null)}
        />
      )}
      {ownCamera && cameraAnchor && (
        <Anchored
          anchor={cameraAnchor}
          label="Camera view options"
          sheetOn="touch"
          raised
          onClose={() => setCameraAnchor(null)}
        >
          <Surface pad="2xs" tone="plain">
            <CameraViewSettings />
            <SettingNotes>
              <Button variant="tonal" place="self-end" onClick={() => setCameraAnchor(null)}>
                Done
              </Button>
            </SettingNotes>
          </Surface>
        </Anchored>
      )}
    </div>
  )
}

function StageAudienceControl({
  stage,
  state,
}: {
  stage: StageOf
  state: ReturnType<typeof useLive<StageState>>
}) {
  if (
    !state.joined ||
    state.mode !== 'stage' ||
    !state.live ||
    !state.self ||
    state.peerStage?.invited ||
    state.peerStage?.lowered.includes(state.self) ||
    !stage.stageAction ||
    state.speakers?.includes(state.self)
  )
    return null
  const raised = state.hands?.includes(state.self) ?? false
  return (
    <CallButton
      icon={Hand}
      size="lg"
      tone={raised ? 'on' : 'idle'}
      label={raised ? 'Lower hand' : 'Raise hand'}
      pressed={raised}
      onClick={() => stage.stageAction?.({ action: raised ? 'lower_hand' : 'raise_hand' })}
    />
  )
}

// On a narrow stage, camera, sharing and Leave move together to the next line.
// The dock uses the available width for each control individually.
function MediaActions({ large, children }: { large: boolean; children: ReactNode }) {
  if (!large) return children
  return (
    <Row gap="xs" justify="center" wrap data-icon-actions="">
      {children}
    </Row>
  )
}

function CallControls({ size = 'lg', children }: { size?: 'lg' | 'sm'; children?: ReactNode }) {
  const here = useCall()
  const state = here?.state
  const ends = usePeerTimeoutEnds(state?.timeoutEnds ?? undefined)
  const devices = useDeviceMenu(
    useAccount().voiceDevices,
    !!state?.cameraAllowed && state.can.video && ends === null && !state.listed
  )
  if (!here || !state?.connected) return children ?? null
  const { call } = here
  const { can, camera, deafened } = state
  const listed = state.listed || ends !== null
  // A mute listed for someone who holds Speak is a timeout's.
  const timedOut = ends !== null || (state.listed && can.speak)
  const forced = listed || !can.speak
  const sightless = timedOut || !can.video
  const hushed = state.hushed
  const muted = state.muted || forced || hushed
  const micTitle = !can.speak
    ? NO_SPEAK
    : forced
      ? TIMED_OUT_MIC
      : hushed
        ? STAFF_MUTED
        : muted
          ? 'Unmute'
          : 'Mute'
  const off = <const T extends string, const O extends string>(timed: T, on: O) =>
    !can.video ? NO_VIDEO : timedOut ? timed : on
  const camTitle = off(TIMED_OUT_CAMERA, camera ? 'Turn off camera' : 'Turn on camera')
  const shareOff = off(TIMED_OUT_SHARE, 'Share screen')
  const toggleMute = call.toggleMute
  const toggleDeafen = call.toggleDeafen
  const toggleCamera = call.toggleCamera
  const lg = size === 'lg'
  const leave = call.leave
  const inVoice = state.channel
  return (
    <Stack gap="sm" align={lg ? 'center' : 'stretch'} place={lg ? undefined : 'w-full'}>
      {lg && state.relay && (
        <Pill title={RELAY_TITLE} data-relay>
          Server relay
        </Pill>
      )}
      {!muted && <TalkButton showStatus={lg} />}
      <Row gap={lg ? 'xs' : '2xs'} justify="center" wrap place="w-full" data-icon-actions="">
        <CallButton
          icon={muted ? MicOff : Mic}
          tone={muted ? 'off' : 'idle'}
          size={lg ? 'lg' : 'bar'}
          label={micTitle}
          pressed={muted}
          disabled={forced || hushed}
          onClick={toggleMute}
          {...devices.secondary('audioinput')}
        />
        {devices.arrow}
        <CallButton
          icon={deafened ? HeadphoneOff : Headphones}
          tone={deafened ? 'off' : 'idle'}
          size={lg ? 'lg' : 'bar'}
          label={deafened ? 'Undeafen' : 'Deafen (others see you as muted)'}
          pressed={deafened}
          onClick={toggleDeafen}
          {...devices.secondary('audiooutput')}
        />
        <CaptionButton claim={here.claim} large={lg} />
        <MediaActions large={lg}>
          {children}
          {state.cameraAllowed && (
            <CallButton
              icon={camera ? Video : VideoOff}
              tone={camera ? 'on' : 'idle'}
              size={lg ? 'lg' : 'bar'}
              label={camTitle}
              pressed={camera}
              disabled={sightless}
              onClick={() => void toggleCamera()}
              {...devices.secondary('videoinput')}
            />
          )}
          {state.screenAllowed && (
            <ShareControl
              call={call}
              state={state}
              size={lg ? 'lg' : 'bar'}
              off={sightless ? unnamed(shareOff) : null}
            />
          )}
          {lg && (
            <CallButton
              icon={PhoneOff}
              tone="danger"
              size="wide"
              label={inVoice ? 'Leave voice' : 'Leave call'}
              onClick={leave}
            />
          )}
        </MediaActions>
      </Row>
      {devices.notice}
      {devices.panel}
    </Stack>
  )
}

// The line over a call's stage, hosted or with a P2P contact: who it is with, its kind, the
// side's own marks and how long it has run. `press`: the menu its line opens.
function StageHeader({
  active,
  name,
  video,
  since,
  badge,
  press,
}: {
  active: boolean
  name: ReactNode
  video: boolean
  since: number | null
  badge: ReactNode
  press?: ReturnType<typeof longPress>
}) {
  return (
    <Surface pad="md" inset="bar" tone="plain" radius="none" place="shrink-0">
      <div className="text-xs text-on-surface-variant" {...press} data-call-head>
        <Row gap="sm" wrap lineGap="2xs">
          <Row as="span" gap="sm" place="max-w-full">
            <span
              aria-hidden
              className={`h-2 w-2 shrink-0 rounded-full ${
                active ? 'bg-status-green' : `bg-status-yellow ${FUNCTIONAL.pulseSafe}`
              }`}
            />
            <Row as="span" gap="2xs" wrap lineGap="none">
              {active ? 'In call with' : 'Calling'}
              {name}
            </Row>
          </Row>
          <Row as="span" gap="sm">
            <span aria-hidden className="@max-xs:hidden">
              ·
            </span>
            <span>{video ? 'Video call' : 'Voice call'}</span>
          </Row>
          {badge}
          {active && since !== null && (
            <span
              title="Call length"
              className="ml-auto shrink-0 font-medium text-on-surface tabular-nums"
            >
              <CallDuration from={since} />
            </span>
          )}
        </Row>
      </div>
    </Surface>
  )
}

const RELAY_TITLE = 'Server relay: audio and video go through the server, not to each person'

const QUALITY: Record<LinkQuality, { label: string; cls: string; Icon: typeof Signal }> = {
  good: { label: 'Voice Connected', cls: 'text-status-green', Icon: Signal },
  connecting: { label: 'Connecting…', cls: 'text-status-yellow', Icon: SignalMedium },
  bad: { label: 'Connection lost', cls: 'text-status-red', Icon: SignalLow },
}

const CALLING = { label: 'Calling…', cls: 'text-status-yellow', Icon: SignalMedium }

// The line a call's dock shows for it: ringing, connecting, lost or connected.
function useCallLine() {
  const { voice, call, roomCall, roomVoice, quality, relay } = useCallMedia()
  const inVoice = voice !== null || roomVoice !== null
  const ringing = !inVoice && (roomCall ? roomCall.state === 'ringing' : call?.state === 'ringing')
  const channel = voice ? String(voice.channelId) : (roomVoice?.ch ?? null)
  return {
    status: ringing ? CALLING : QUALITY[quality],
    measured: !ringing && quality === 'good',
    relay,
    channel,
  }
}

// The signal of the call that holds the media, with its details on a press.
function CallSignal() {
  const claim = useCallClaim()
  const { status, measured, relay, channel } = useCallLine()
  const stages = claim ? featureAt(stageFeature, claim.place) : null
  const stage = stages && !isUnsupported(stages) ? stages.at(channel) : null
  // A person of the call by the name the stage shows them under.
  const nameOf = (who: string) => {
    if (!stage) return who
    const user = stage.user(who)
    return stage.state.get().local ? (
      <Name of={p2pName(user.display_name, false)} look="truncate" />
    ) : (
      <Name of={personName(shownUser(user, null))} look="truncate" />
    )
  }
  return <ConnectionButton fixed={measured ? null : status} server={relay} nameOf={nameOf} />
}

// The call's signal and state in a line, where no dock shows them (a phone's call page).
function CallLine() {
  const { status } = useCallLine()
  return (
    <Row gap="xs" justify="center" data-call-line>
      <CallSignal />
      <span className={`min-w-0 text-sm font-semibold wrap-anywhere ${status.cls}`}>
        {status.label}
      </span>
    </Row>
  )
}

// How far a P2P voice mesh goes, past `voice.fitAudio` people (`fitVideo` with video). Joining
// is never blocked.
// What a P2P voice channel says once it holds more people than device-to-device links carry
// well. A call that goes through the server relay says nothing.
export function MeshNotice({
  users,
  at,
  relayed,
}: {
  users: readonly VoiceUser[]
  at: 'stage' | 'dock'
  relayed: boolean
}) {
  const identity = useP2pApp()
  const p2pApp = identity?.p2p

  const fit = p2pApp?.limits().voice
  if (!fit || relayed) return null
  if (
    !pastFit(
      users.length,
      users.some(u => u.video),
      fit
    )
  )
    return null
  const note = (
    <Surface
      role="note"
      data-p2p-voice-notice
      as="p"
      pad="sm"
      inset="bar"
      tone="plain"
      radius="md"
      text="xs"
      ink="strong"
      look="border border-dashed border-tertiary bg-tertiary-container/40"
    >
      {voiceNotice(fit)}
    </Surface>
  )
  return at === 'stage' ? (
    <Surface pad="lg" inset="bar" tone="plain" radius="none" align="start" place="shrink-0">
      {note}
    </Surface>
  ) : (
    <Surface pad="2xs" tone="plain" radius="none">
      {note}
    </Surface>
  )
}

const NO_USERS: VoiceUser[] = []

// Where the dock's call is: the person of a DM call, else the channel or contact name.
export function DockPlace({ place, peer }: { place: string; peer?: UserRef }) {
  return peer ? (
    <Name of={personName(asAccount(peer, 'call'))} withUsername />
  ) : (
    <Covered what="place">
      <Masked text={place} />
    </Covered>
  )
}

function CallOwner({ children }: { children: ReactNode }) {
  const shown = useAccount()
  const call = useSyncExternalStore(
    client.calls.subscribe,
    client.calls.current,
    client.calls.current
  )
  const session = call?.account ?? shown
  const identity = claimApp(call)
  const content = identity ? <P2pProvider identity={identity}>{children}</P2pProvider> : children
  return shown === session ? (
    content
  ) : (
    <AccountProvider session={session}>{content}</AccountProvider>
  )
}

export function VoiceDock() {
  return (
    <CallOwner>
      <VoiceDockBody />
    </CallOwner>
  )
}

export function ExpandedCallPane() {
  const call = useSyncExternalStore(
    client.calls.subscribe,
    client.calls.expandedCall,
    client.calls.expandedCall
  )
  if (!call) return null
  return (
    <Dialog
      layer="page"
      full
      title={
        call.place.kind === 'p2pRoom' || call.place.kind === 'hostedServer'
          ? 'Voice channel'
          : 'Call'
      }
      onClose={client.calls.collapse}
    >
      <CallOwner>
        <Stack gap="sm" look="@container">
          <ExpandedStage place={call.place} />
          <CallLine />
        </Stack>
      </CallOwner>
    </Dialog>
  )
}

function ExpandedStage({ place }: { place: CallPlace }) {
  const hosted = useStore(s => (place.kind === 'hostedServer' ? s.voice?.channelId : null))
  const peer = useP2p(s => (place.kind === 'p2pRoom' ? s.voice?.ch : null))
  return (
    <div className="flex h-dvh-60 min-h-36 @xs:max-sm:h-dvh-80">
      <VoiceGrid place={place} channel={hosted != null ? String(hosted) : (peer ?? null)} />
    </div>
  )
}

function VoiceDockBody() {
  const claim = useCallClaim()
  const identity = useP2pApp()
  const p2pServer = identity?.p2pServer
  const p2pApp = identity?.p2p
  const p2pDm = identity?.p2pDm
  const p2pVoice = identity?.p2pVoice
  const peerCall = identity?.p2pCall

  const account = useAccount()
  const { voice, call, roomCall, roomVoice, connected, quality, relay } = useCallMedia()
  const contactName = useP2p(s => (roomCall ? contactNameOf(s, roomCall.peer) : ''))
  const sv = useP2p(s => (roomVoice ? s.servers[roomVoice.room] : undefined))
  const ownSv = useP2p(s => ownsP2pServer(sv, s.me))
  const servers = useStore(s => s.servers)
  const dms = useStore(s => s.dms)
  const me = useStore(s => s.me)
  const openChannel = useStore(s => s.openChannel)
  const openDm = useStore(s => s.openDm)
  const leaveVoice = useStore(s => s.leaveVoice)
  const hangupCall = useStore(s => s.hangupCall)
  if (!connected) return null
  const detail = voice ? servers[voice.server] : undefined
  const users = (roomVoice && sv?.voice[roomVoice.ch]) || NO_USERS
  const place = voice
    ? (detail?.channels.find(c => c.id === voice.channelId)?.name ?? 'voice')
    : roomVoice
      ? (sv?.channels.find(c => c.id === roomVoice.ch)?.name ?? 'voice')
      : roomCall
        ? contactName
        : (call?.dmUsers.find(u => u !== me?.username) ?? 'call')
  const dmPeer =
    voice || roomVoice || roomCall ? undefined : dms.find(d => d.id === call?.dmId)?.other
  const inVoice = voice !== null || roomVoice !== null
  const ringing = !inVoice && (roomCall ? roomCall.state === 'ringing' : call?.state === 'ringing')
  const status = ringing ? CALLING : QUALITY[quality]
  return (
    <Surface pad="sm" tone="base" radius="none" border="top" safe place="shrink-0">
      <Stack gap="sm">
        <Row gap="sm">
          <CallSignal />
          <div className="min-w-0 flex-1">
            {account !== client.shown() && <AccountLabel />}
            <Row gap="xs" wrap lineGap="none">
              <p className={`min-w-0 truncate text-sm leading-tight font-semibold ${status.cls}`}>
                {status.label}
              </p>
              <PttStatus />
              {relay && (
                <span
                  role="img"
                  aria-label={RELAY_TITLE}
                  title={RELAY_TITLE}
                  className="flex shrink-0 text-on-surface-variant"
                >
                  <Server size={14} aria-hidden />
                </span>
              )}
            </Row>
            <span className="flex max-w-full min-w-0 text-xs leading-tight">
              <LinkButton
                title={`Go to ${inVoice ? 'voice channel' : 'call'}`}
                onClick={() => {
                  if (identity && (roomVoice || roomCall)) {
                    if (claim && account !== client.shown()) {
                      client.calls.expand(claim)
                      return
                    }
                    account.identities.show(identity)
                  }
                  if ((voice || call) && account !== client.shown()) client.show(account, 'none')
                  if (voice) void openChannel(voice.server, voice.channelId)
                  else if (roomVoice) p2pServer?.open(roomVoice.room, roomVoice.ch)
                  else if (roomCall) {
                    p2pApp?.openHome()
                    void p2pDm?.openDm(roomCall.peer)
                  } else if (call) void openDm(call.dmId)
                }}
                tone="muted"
              >
                {roomVoice && <P2pBadge />}
                <span className={`truncate ${roomVoice ? 'max-w-3/5 shrink-0' : ''}`}>
                  <DockPlace place={place} peer={dmPeer} />
                </span>
                {roomCall && <P2pBadge />}
                {voice && detail && (
                  <>
                    <span className="shrink-0">/</span>
                    <Name of={serverName(detail)} look="truncate" />
                  </>
                )}
                {roomVoice && sv && (
                  <>
                    <span className="shrink-0">/</span>
                    <Name of={roomName(sv.name, ownSv)} look="min-w-0 truncate" />
                  </>
                )}
              </LinkButton>
            </span>
          </div>
          <CallButton
            icon={PhoneOff}
            tone="quiet"
            size="sm"
            label={inVoice ? 'Disconnect' : 'Leave call'}
            onClick={() =>
              voice
                ? leaveVoice()
                : roomVoice
                  ? p2pVoice?.leave()
                  : roomCall
                    ? peerCall?.hangup()
                    : hangupCall()
            }
          />
        </Row>
        {roomVoice && <MeshNotice users={users} at="dock" relayed={relay} />}
        {claim && <CaptionLine claim={claim} dock />}
        <CallControls size="sm" />
      </Stack>
    </Surface>
  )
}

function useIdle(enabled: boolean, bar: RefObject<HTMLDivElement | null>) {
  const [idle, setIdle] = useState(false)
  const timer = useRef<Cancel | null>(null)
  const arm = () => {
    timer.current?.()
    const tick = () => {
      const el = bar.current
      if (el && (el.matches(':hover') || el.contains(document.activeElement)))
        timer.current = time().after(1000, tick)
      else setIdle(true)
    }
    timer.current = time().after(3000, tick)
  }
  const wake = () => {
    setIdle(false)
    if (enabled) arm()
    else timer.current?.()
  }
  const armRef = useRef(arm)
  useEffect(() => {
    armRef.current = arm
  })
  useEffect(() => {
    if (!enabled) setIdle(false)
    else armRef.current()
    return () => {
      timer.current?.()
    }
  }, [enabled])
  return { idle: enabled && idle, wake }
}

// The stage of a DM's call over its conversation, hosted or P2P: taller while a screen is
// shared.
export function DmCallStage({ place, tall }: { place: HostedDm | P2pDm; tall: boolean }) {
  return (
    <div
      {...(place.kind === 'p2pDm' ? { 'data-p2p-stage': '' } : {})}
      className={`flex shrink-0 flex-col overflow-hidden ${tall ? 'h-dvh-70' : 'h-dvh-45'}`}
    >
      <VoiceGrid key={place.id} place={place} />
    </div>
  )
}

export function VoiceGrid({
  place,
  channel = null,
  topicInHeader = false,
}: {
  place: CallPlace
  channel?: string | null
  topicInHeader?: boolean
}) {
  const here = featureAt(stageFeature, place)
  return isUnsupported(here) ? null : (
    <Stage stage={here.at(channel)} place={place} channel={channel} topicInHeader={topicInHeader} />
  )
}

function Stage({
  stage,
  place,
  channel,
  topicInHeader,
}: {
  stage: StageOf
  place: CallPlace
  channel: string | null
  topicInHeader: boolean
}) {
  const { store, lifetime } = useAccount()
  const pinScope = [
    place.kind,
    place.id,
    channel ?? '',
    place.kind === 'p2pRoom' || place.kind === 'p2pDm' ? place.app.localId : 'account',
  ].join(':')
  const pinStorageKey = place.account.conn.scoped(`rchat_tile_pins:${pinScope}`)
  const [pins, setPins] = useState<string[]>(() => readPins(readLocal(pinStorageKey)))
  useEffect(() => {
    setPins(readPins(readLocal(pinStorageKey)))
  }, [pinStorageKey])
  const me = useStore(s => s.me)
  const coarse = useMedia(COARSE_QUERY)
  const st = useLive(stage.state)
  const { joined, self, users, local, server } = st
  const now = useNow(st.timeouts.some(t => t.until > time().now()))
  const silenced = [...st.silenced, ...st.timeouts.filter(t => t.until > now).map(t => t.who)]
  const { hushed, unseen, selfAudio } = st

  const tint = (user: UserRef) =>
    bannerColor(
      user,
      user.username === me?.username
        ? me.banner_color
        : cachedProfile(profileKey(user.username, server), lifetime.sessionMark())?.banner_color
    )

  const people: TileData[] = users.map(u => {
    const user = stage.user(u)
    const base = {
      key: u,
      user,
      pending: false,
      tint: tint(user),
      screen: false,
      shareId: null,
      local,
      own: local ? u === self : undefined,
    }
    const quiet = silenced.includes(u) || hushed.includes(u)
    const status = (own: boolean, live: { muted: boolean } | null) =>
      voiceStatus({
        self: own,
        selfAudio,
        live,
        roster: st.roster(u),
        forced: hushed.includes(u) ? 'staff' : silenced.includes(u) ? 'timeout' : null,
      })
    if (joined && u === self) {
      const media = stage.own(quiet)
      return { ...base, ...media, status: status(true, null) }
    }
    const media = stage.seat(u, quiet, silenced.includes(u) || unseen.includes(u))
    return { ...base, ...media, status: status(false, media.live) }
  })
  const screenOf = (t: TileData): TileData | null => {
    if (!joined) return null
    const u = t.user.username
    const share = stage.share(u, u === self, silenced.includes(u) || unseen.includes(u))
    if (share.id === null || (!share.stream && !share.watch)) return null
    return {
      ...t,
      key: screenKey(u),
      stream: share.stream,
      hasVideo: share.stream !== null,
      watch: share.watch,
      picture: share.picture ?? null,
      speaking: false,
      ownCamera: false,
      screen: true,
      shareId: share.id,
      ownShare: u === self,
      sharing: false,
    }
  }
  const seats = people.map(p => (screenOf(p) === null ? p : { ...p, sharing: true }))
  const speakers = useStable(seats.filter(p => p.speaking).map(p => p.key))
  const [spokeAt, setSpokeAt] = useState<ReadonlyMap<string, number>>(() => new Map())
  useEffect(() => {
    if (speakers.length === 0) return
    const at = time().now()
    setSpokeAt(old => new Map([...old, ...speakers.map((k): [string, number] => [k, at])]))
  }, [speakers])
  const lastN = useLastN()
  const picked = lastSpeakers(
    seats,
    p => p.key,
    new Map([...spokeAt, ...speakers.map((k): [string, number] => [k, Infinity])]),
    lastN,
    p => p.key === self
  )
  const shown = new Set(picked.shown)
  const live = stageTiles(seats, screenOf).filter(
    t => t.screen || shown.has(t) || st.hostedSpotlight?.includes(t.key)
  )
  // Shares that ended while the reader watched them keep a tile that says so.
  const [ended, setEnded] = useState<readonly string[]>([])
  const sharingNow = useStable(live.filter(t => t.screen).map(t => t.user.username))
  const watchedNow = useStable(
    live.filter(t => t.screen && t.watch?.watching).map(t => t.user.username)
  )
  const watchedBefore = useRef<readonly string[]>([])
  useEffect(() => {
    const next = endedShares(ended, watchedBefore.current, { sharing: sharingNow, present: users })
    watchedBefore.current = watchedNow
    if (next.length !== ended.length || next.some((who, i) => who !== ended[i])) setEnded(next)
  }, [ended, sharingNow, watchedNow, users])
  const tiles: TileData[] = [
    ...people
      .filter(p => ended.includes(p.user.username) && !sharingNow.includes(p.user.username))
      .map(p => ({
        ...p,
        key: `${p.key}:ended`,
        stream: null,
        hasVideo: false,
        watch: null,
        speaking: false,
        ownCamera: false,
        screen: true,
        ended: true,
      })),
    ...live,
  ]
  const left = seats.find(p => !shown.has(p))
  if (left && picked.more > 0)
    tiles.push({
      ...left,
      key: MORE_KEY,
      stream: null,
      hasVideo: false,
      speaking: false,
      screen: false,
      more: picked.more,
    })
  // With automatic watching, each new share is watched once; stopping it stays stopped.
  const watchStreams = useDisplay(s => s.display.watchStreams)
  useEffect(() => {
    if (!watchStreams) return
    const started = autoWatched.get(store) ?? new Set<string>()
    autoWatched.set(store, started)
    for (const t of live) {
      if (!t.screen || t.shareId === null || !t.watch || started.has(t.shareId)) continue
      started.add(t.shareId)
      if (!t.watch.watching) t.watch.set(true)
    }
  })
  if (st.pending !== null) {
    const user = stage.user(st.pending)
    tiles.push({
      local,
      own: local ? false : undefined,
      key: st.pending,
      user,
      stream: null,
      hasVideo: false,
      status: VOICE_STATUS_ON,
      speaking: false,
      ownCamera: false,
      pending: true,
      tint: tint(user),
      screen: false,
      shareId: null,
    })
  }
  const tileKeyStamp = tiles.map(t => t.key).join('|')
  useEffect(() => {
    const next = keepPins(pins, tileKeyStamp ? tileKeyStamp.split('|') : [])
    if (next.length === pins.length && next.every((key, i) => key === pins[i])) return
    setPins(next)
    writeLocal(pinStorageKey, writePins(next))
  }, [pinStorageKey, pins, tileKeyStamp])
  const promoted = st.hostedSpotlight?.length
    ? [...pins, ...st.hostedSpotlight]
    : st.peerStage?.spotlight.length
      ? [...pins, ...st.peerStage.spotlight]
      : pins
  const arrangedTiles = promoted.length
    ? [...tiles].sort((a, b) => {
        const ai = promoted.indexOf(a.key)
        const bi = promoted.indexOf(b.key)
        return (ai < 0 ? Number.MAX_SAFE_INTEGER : ai) - (bi < 0 ? Number.MAX_SAFE_INTEGER : bi)
      })
    : tiles
  const head = st.head
  const relayed = useCall()?.state.relay ?? false
  const callDm = useStore(s => (s.call?.kind === 'rtc' ? s.call.dmId : null))
  const dmOfCall = useStore(s =>
    callDm === null ? null : (s.dms.find(d => d.id === callDm) ?? null)
  )
  const acct = useAccount()

  const [focusRaw, setFocus] = useState<string | null>(null)
  const focus = keepFocus(
    focusRaw,
    arrangedTiles.map(t => t.key)
  )
  useEffect(() => {
    if (focus === null && focusRaw !== null) setFocus(null)
  }, [focus, focusRaw])
  const shares = useStable(
    arrangedTiles.flatMap((t): LiveShare[] =>
      t.screen && t.shareId !== null && t.hasVideo
        ? [{ key: t.key, id: t.shareId, own: t.user.username === self }]
        : []
    )
  )
  useEffect(() => {
    const next = autoFocus(seenShares.get(store) ?? new Set(), shares)
    seenShares.set(store, next.seen)
    if (next.focus !== null) setFocus(next.focus)
  }, [store, shares])
  const area = useRef<HTMLDivElement>(null)
  const previewFocus = useRef<string | null>(null)
  const preview = useStageStore(stage.preview)
  const previewKey =
    preview &&
    arrangedTiles.find(
      t => t.screen && t.user.username === preview.who && t.shareId === preview.capture
    )?.key
  useEffect(() => {
    if (!preview || stage.preview.getState() !== preview) return
    if (previewKey) {
      previewFocus.current = previewKey
      setFocus(previewKey)
    }
    stage.preview.setState(null, true)
  }, [stage, preview, previewKey])
  useLayoutEffect(() => {
    const key = previewFocus.current
    if (!key || focus !== key) return
    previewFocus.current = null
    const tile = area.current?.querySelector<HTMLElement>(`[data-tile="${CSS.escape(key)}"]`)
    const target = tile?.parentElement?.querySelector<HTMLElement>('[data-watch-source]') ?? tile
    target?.focus()
  })
  const refocus = useRef<string | null>(null)
  const firstTile = useRef(0)
  useLayoutEffect(() => {
    firstTile.current = Math.min(firstTile.current, Math.max(0, arrangedTiles.length - 1))
  }, [arrangedTiles.length])
  useEscape(() => {
    if (focus !== null) firstTile.current = arrangedTiles.findIndex(t => t.key === focus)
    refocus.current = focus
    setFocus(null)
  }, 'stage')
  useEffect(() => {
    const key = refocus.current
    const el = area.current
    refocus.current = null
    const active = document.activeElement
    if (key === null || !el || (active && active !== document.body && !el.contains(active))) return
    el.querySelector<HTMLElement>(`[data-tile="${CSS.escape(key)}"]`)?.focus()
  })

  const box = useStageBox(area)
  const anyVideo = arrangedTiles.some(t => t.hasVideo)
  const bar = useRef<HTMLDivElement>(null)
  const { idle, wake } = useIdle(joined && anyVideo && !coarse, bar)
  const tileGap = TILE_GAP * box.zoom
  const fit = fitGrid(arrangedTiles.length, box.width, box.height, tileGap)
  const pages = gridPages(arrangedTiles.length, box)
  const focused = focus === null ? undefined : arrangedTiles.find(t => t.key === focus)
  const others = arrangedTiles.filter(t => t.key !== focus)
  const paged = coarse && pages.count > 1
  // A participant strip or page controls must leave room for the main tile.
  const tileArea = paged || (focused && others.length > 0) ? 'min-h-48' : 'min-h-20'

  // The others' cameras the stage draws, each with the layer its tile's size needs.
  const density = typeof window === 'undefined' ? 1 : window.devicePixelRatio
  const tileHeight = (t: TileData) =>
    focused
      ? t.key === focused.key
        ? box.height
        : STRIP_HEIGHT
      : paged
        ? fitGrid(pages.size, box.width, box.height, tileGap).height
        : fit.height
  const drawn = useStable(
    joined
      ? arrangedTiles.flatMap((t): [string, Quality][] =>
          t.screen || t.more || t.pending || t.key === self
            ? []
            : [[t.key, tileQuality(tileHeight(t), density)]]
        )
      : null
  )
  const [view] = useState(() => Symbol('stage'))
  useEffect(() => {
    if (drawn) stage.show(view, new Map(drawn))
  }, [stage, view, drawn])
  useEffect(() => {
    if (joined) return () => stage.show(view, null)
  }, [stage, view, joined])

  const tile = (t: TileData, mode: 'grid' | 'focus' | 'strip', grid = fit) =>
    t.more ? (
      <MoreTile
        key={t.key}
        count={t.more}
        compact={mode === 'strip'}
        width={mode === 'grid' ? grid.width : undefined}
        height={mode === 'grid' ? grid.height : undefined}
      />
    ) : (
      <Tile
        key={t.key}
        tile={t}
        playbackPlace={
          joined && t.user.username !== self && !t.pending && !t.ended ? place : undefined
        }
        server={server}
        focused={mode === 'focus'}
        compact={mode === 'strip'}
        pinned={pins.includes(t.key)}
        width={mode === 'grid' ? grid.width : undefined}
        height={mode === 'grid' ? grid.height : undefined}
        onToggle={() => {
          firstTile.current = tiles.findIndex(item => item.key === t.key)
          refocus.current = t.key
          setFocus(toggleFocus(focus, t.key))
        }}
        onTogglePin={() => {
          const next = togglePin(pins, t.key)
          setPins(next)
          writeLocal(pinStorageKey, writePins(next))
          if (focus === null && next.includes(t.key)) setFocus(t.key)
        }}
        adding={watchedNow.length > 0}
        onClose={t.ended ? () => setEnded(ended.filter(who => who !== t.user.username)) : undefined}
      />
    )

  // In a narrow room, put participants first. Room actions and tiles scroll
  // together above the controls, even when the controls take several lines.
  const content = (
    <Stack gap="none" place="min-h-0 flex-1 overflow-y-auto" look="@container">
      {channel && (place.kind === 'hostedServer' || place.kind === 'p2pRoom') && (
        <Row gap="none" wrap place="shrink-0" look="bg-surface-container-low">
          <RoomEventHeader place={place} channel={channel} />
          {place.kind === 'hostedServer' && joined && me && (
            <HostedStageBar
              key={pinScope + '/' + me.username}
              place={place}
              channel={channel}
              users={users}
              shares={sharingNow}
            />
          )}
          {place.kind === 'p2pRoom' && st.peerStage && (
            <PeerStageBar
              key={pinScope + '/' + self}
              place={place}
              ch={channel}
              state={st}
              stage={stage}
            />
          )}
        </Row>
      )}
      {head?.kind === 'contact' && (
        <StageHeader
          active={head.active}
          name={
            <Name
              of={p2pName(head.name)}
              after={head.active ? undefined : '…'}
              look="truncate font-medium text-on-surface"
            />
          }
          video={head.video}
          since={head.since}
          badge={<P2pBadge />}
        />
      )}
      {head?.kind === 'dm' && (
        <StageHeader
          active={head.active}
          name={
            <Name
              of={head.name}
              withUsername
              fit
              after={head.active ? null : '…'}
              look="truncate font-medium text-on-surface"
            />
          }
          video={head.video}
          since={head.since}
          badge={
            <>
              {head.direct && <DirectBadge />}
              {!head.direct && callDm !== null && <CallModeMark dm={callDm} />}
            </>
          }
          press={
            dmOfCall && !head.direct
              ? longPress((x, y) =>
                  openActionMenu(x, y, { kind: 'dm', dm: dmOfCall, where: 'header' }, {}, acct)
                )
              : undefined
          }
        />
      )}
      {!topicInHeader && st.topic?.topic && (
        <Surface pad="lg" inset="bar" tone="plain" radius="none" align="start" place="shrink-0">
          <ChannelTopic channel={st.topic} variant="voice" />
        </Surface>
      )}
      {st.mesh && <MeshNotice users={st.mesh} at="stage" relayed={joined && relayed} />}
      {head?.kind === 'dm' && !head.direct && callDm !== null && <CallNotices dm={callDm} />}
      <div
        ref={area}
        {...playsOnly('call.tile')}
        className={`voice-stage flex-1 overflow-y-auto ${tileArea} ${channel ? '@max-2xs:order-first' : ''}`}
      >
        {focused ? (
          <Stack gap="sm" place="h-full min-h-0">
            <div className="min-h-0 flex-1">{tile(focused, 'focus')}</div>
            {others.length > 0 && (
              <div className="shrink-0 overflow-x-auto">
                <Row gap="sm" align="stretch" place="mx-auto w-fit max-w-full">
                  {others.map(t => tile(t, 'strip'))}
                </Row>
              </div>
            )}
          </Stack>
        ) : paged ? (
          <VoicePages
            tiles={arrangedTiles}
            pages={pages}
            firstTile={firstTile}
            stageBox={box}
            renderTile={(t, fit) => tile(t, 'grid', fit)}
          />
        ) : arrangedTiles.length > 0 ? (
          <Row
            gap="sm"
            justify="center"
            wrap
            look="min-h-full content-center-safe"
            place="mx-auto w-full"
            at={{ maxWidth: fit.cols * fit.width + (fit.cols - 1) * tileGap }}
          >
            {box.width > 0 && arrangedTiles.map(t => tile(t, 'grid'))}
          </Row>
        ) : (
          <Stack gap="2xs" align="center" justify="center" place="h-full">
            <p className="text-center text-lg font-semibold text-on-surface">No one is here yet</p>
            <p className="text-center text-sm text-on-surface-variant">{st.empty}</p>
          </Stack>
        )}
      </div>
    </Stack>
  )
  return (
    <div
      onPointerMove={wake}
      onPointerDown={wake}
      onFocus={wake}
      className={`stage relative flex min-h-0 w-full flex-1 flex-col overflow-hidden ${
        idle ? 'cursor-none' : ''
      }`}
    >
      {content}
      {joined && <StageCaptions stage={stage} />}
      <Inset
        data-voice-footer=""
        row
        pad={coarse ? 'sm' : 'md'}
        align="start"
        justify="center"
        safe={channel !== null}
        look={`bg-linear-to-t from-surface-container-lowest/90 to-transparent transition-opacity duration-300 ${idle ? 'opacity-0' : 'opacity-100'}`}
        place={st.clear ? 'max-h-2/3 shrink-0 overflow-y-auto' : 'hidden'}
      >
        <div ref={bar} className="max-w-full" onFocus={wake}>
          {joined ? (
            <CallControls>
              <StageAudienceControl stage={stage} state={st} />
            </CallControls>
          ) : st.join.kind === 'shut' ? (
            arrangedTiles.length > 0 && (
              <Surface
                as="p"
                pad="lg"
                inset="chip"
                tone="high"
                radius="full"
                elevation={1}
                text="sm"
                ink="muted"
              >
                {st.join.line}
              </Surface>
            )
          ) : (
            st.join.kind === 'join' && (
              <Button
                data-voice-join
                disabled={!st.join.can}
                title={st.join.can ? undefined : NO_CONNECT}
                onClick={stage.join}
                place="shrink-0"
                variant="accept"
                size="md"
                icon={Phone}
              >
                Join voice
              </Button>
            )
          )}
        </div>
      </Inset>
    </div>
  )
}

export function CallBanner() {
  const sessions = useLiveSessions()
  return (
    <>
      <CallOwner>
        <VoiceAudio />
        <CallShareSetup />
        <CallStats />
      </CallOwner>
      <CallCameraPreview />
      <CallStack>
        {sessions.map(account => (
          <AccountProvider key={account.renderKey} session={account}>
            <CallBannerBody />
          </AccountProvider>
        ))}
      </CallStack>
    </>
  )
}

function CallBannerBody() {
  const account = useAccount()
  const call = useStore(s => s.call)
  const streamer = useStore(s => s.streamer)
  const me = useStore(s => s.me)
  const view = useStore(s => s.view)
  const acceptCall = useStore(s => s.acceptCall)
  const declineCall = useStore(s => s.declineCall)
  const hangupCall = useStore(s => s.hangupCall)
  const openDm = useStore(s => s.openDm)
  const dms = useStore(s => s.dms)
  const ringing = call !== null && call.state === 'ringing' && me !== null
  const incoming = ringing && call.from !== me.username
  const canRing = useStore(
    s =>
      !call ||
      (allowsAlert(s.notifyPrefs, 'calls', account.time.now()) &&
        pingToast(resolveNotify(s.notifyPrefs, { kind: 'dm', id: call.dmId }, account.time.now())))
  )
  const shown = account === client.shown()
  const watching = shown && view?.kind === 'dm' && view.dmId === call?.dmId
  const other = useStore(s =>
    call && me ? userRefFor(s, call.dmUsers.find(u => u !== me.username) ?? me.username) : null
  )
  if (!call) return <ContactCallBanners />
  if (!ringing || !other || (incoming && !canRing) || (!incoming && watching)) return null
  const go = () => {
    if (account !== client.shown()) client.show(account, 'none')
    void openDm(call.dmId)
  }
  const p2pCall = call.kind === 'p2p'
  const dm = dms.find(d => d.id === call.dmId)
  return (
    <RingBanner
      incoming={incoming}
      user={other}
      streamer={streamer}
      caller={personName(asAccount(other, 'call'))}
      type={ringing => <CallType video={call.video} p2p={p2pCall} incoming={ringing} />}
      account={!shown && <AccountLabel />}
      notes={
        !p2pCall && (
          <>
            <CallModeMark dm={call.dmId} />
            <CallNotices dm={call.dmId} />
          </>
        )
      }
      link={{
        title: 'Go to DM',
        lead: 'DM with',
        name: (
          <Name
            of={personName(asAccount(dm?.other ?? other, 'call'))}
            withUsername
            look="truncate"
          />
        ),
      }}
      onGo={go}
      onCancel={hangupCall}
      onDecline={declineCall}
      onAccept={() => void acceptCall()}
    />
  )
}

// A ringing call, hosted or with a P2P contact: a pill while you call out (go to the call, or
// cancel it), the incoming card while someone calls you.
export function RingBanner({
  incoming,
  user,
  streamer,
  caller,
  type,
  account,
  notes,
  link,
  p2p = false,
  accepting,
  onGo,
  onCancel,
  onAccept,
  onDecline,
}: {
  incoming: boolean
  user: UserRef
  streamer: boolean
  caller: NameValue
  type: (incoming: boolean) => ReactNode
  // The account the call is on, while another one shows.
  account?: ReactNode
  notes?: ReactNode
  link: { title: 'Go to DM' | 'Go to conversation'; lead: string; name: ReactNode }
  p2p?: boolean
  accepting?: boolean
  onGo: () => void
  onCancel: () => void
  onAccept: () => void
  onDecline: () => void
}) {
  const avatar = (size: number) => <RingAvatar user={user} size={size} streamer={streamer} />
  if (!incoming)
    return (
      <Surface
        role="status"
        pad="xs"
        tone="high"
        radius="full"
        elevation={3}
        look="max-w-screen-inset"
        place="pointer-events-auto shrink-0"
      >
        <Row gap="md">
          <CardButton title="Go to call" onClick={onGo} place="min-w-0" pad="none">
            {avatar(28)}
            <span className="flex min-w-0 flex-col text-left">
              <span className="text-sm">
                <Row as="span" gap="2xs">
                  Calling
                  <Name of={caller} withUsername={!p2p} look="truncate font-medium" />…
                </Row>
              </span>
              {account}
              {type(false)}
            </span>
          </CardButton>
          <CallButton
            icon={PhoneOff}
            tone="danger"
            size="md"
            label="Cancel call"
            onClick={onCancel}
          />
        </Row>
      </Surface>
    )
  return (
    <IncomingCard
      p2p={p2p}
      accepting={accepting}
      onDecline={onDecline}
      onAccept={() => {
        onGo()
        onAccept()
      }}
    >
      <span className="max-sm:hidden">{avatar(72)}</span>
      <span className="sm:hidden">{avatar(40)}</span>
      <div className="call-card-who">
        <Name of={caller} withUsername={!p2p} look="w-full truncate text-base font-semibold" />
        {account}
        {type(true)}
        {notes}
        <span className="flex max-w-full min-w-0 text-xs">
          <LinkButton title={link.title} onClick={onGo} tone="muted">
            <MessageCircle size={12} aria-hidden className="shrink-0" />
            <span className="shrink-0">{link.lead}</span>
            {link.name}
          </LinkButton>
        </span>
      </div>
    </IncomingCard>
  )
}

function RingAvatar({ user, size, streamer }: { user: UserRef; size: number; streamer: boolean }) {
  return (
    <span className="relative flex shrink-0 rounded-full">
      <span
        aria-hidden
        className={`pointer-events-none absolute inset-0 rounded-full bg-status-green/40 ${FUNCTIONAL.ring}`}
      />
      <span
        aria-hidden
        className={`pointer-events-none absolute inset-0 rounded-full bg-status-green/30 ${FUNCTIONAL.ringLate}`}
      />
      <span className="relative flex rounded-full ring-2 ring-status-green">
        {streamer ? (
          <AvatarHidden size={size} />
        ) : (
          <UserAvatar person={asAccount(user, 'call')} size={size} />
        )}
      </span>
    </span>
  )
}

function ContactCallBanners() {
  const { identities } = useAccount()
  const snapshot = () =>
    identities
      .list()
      .map(app => app.localId)
      .join(',')
  const ids = useSyncExternalStore(identities.subscribe, snapshot, snapshot)
  return ids
    .split(',')
    .filter(Boolean)
    .map(id => (
      <P2pProvider key={id} identity={identities.get(id) ?? null}>
        <ContactCallBanner />
      </P2pProvider>
    ))
}

// The ringing card of a call with a P2P contact: the same card as an instance call, with the P2P
// chip. A quiet call (the conversation is set to "Nothing" or muted) rings only in the
// conversation itself.
function ContactCallBanner() {
  const identity = useP2pApp()
  const p2pUser = identity?.p2pUser
  const p2pApp = identity?.p2p
  const p2pDm = identity?.p2pDm
  const peerCall = identity?.p2pCall

  const account = useAccount()
  const viewed = () => account.identities.viewed()
  const selected = useSyncExternalStore(account.identities.subscribe, viewed, viewed)
  const shown = account === client.shown() && selected === identity
  const c = useP2p(s => s.call)
  const quiet = useP2p(s => s.callQuiet)
  const accepting = useP2p(s => s.callAccepting)
  const watching = useP2p(s => s.home && s.chat !== null && s.chat.room === s.call?.room)
  const name = useP2p(s => (s.call ? contactNameOf(s, s.call.peer) : ''))
  const streamer = useStore(s => s.streamer)
  const voice = useStore(s => s.voice)
  if (!c || c.state !== 'ringing' || voice) return null
  const incoming = c.dir === 'in'
  if (incoming ? quiet : shown && watching) return null
  if (!p2pUser) return null
  const user = p2pUser(c.peer, name)
  const go = () => {
    if (account !== client.shown() && !client.show(account)) return
    if (identity) account.identities.show(identity)
    p2pApp?.openHome()
    void p2pDm?.openDm(c.peer)
  }
  return (
    <RingBanner
      p2p
      incoming={incoming}
      accepting={accepting}
      user={user}
      streamer={streamer}
      caller={p2pName(name)}
      type={ringing => <CallType video={c.video} p2p incoming={ringing} chip={<P2pBadge />} />}
      link={{
        title: 'Go to conversation',
        lead: 'Conversation with',
        name: <Name of={p2pName(name)} look="truncate" />,
      }}
      onGo={go}
      onCancel={() => peerCall?.hangup()}
      onDecline={() => peerCall?.decline()}
      onAccept={() => void peerCall?.accept()}
    />
  )
}
