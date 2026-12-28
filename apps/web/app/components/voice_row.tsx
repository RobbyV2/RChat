'use client'

import { longPress } from './context_menu'
import { PrivateMark } from './channel_marks'
import { guestCalled, labelWith, p2pName, type NameValue, notAName } from '../lib/names'
import type { UserRef } from '../lib/types'
import { personName } from '../lib/names'
import { Name, useNameLabels } from './name'
import { channelHint } from './channel_hint'
import { Tooltip } from './tooltip'
import { Covered } from './covered'
import type { ContextMenuOptions } from '../lib/store_types'
import { Volume2 } from 'lucide-react'
import { useStore } from '../lib/client/react'
import { isGuestName } from '../lib/guest_voice'
import type { ChannelEntry } from '../lib/place/channels'
import { isUnsupported } from '../lib/place/feature'
import { useFeature, useLive, usePlace } from '../lib/place/react'
import { useChannelCan } from '../lib/place/use_rights'
import { stage as stageFeature } from '../lib/place/stage'
import { voice as voiceFeature, type Voice, type VoiceSeat } from '../lib/place/voice'
import { userRefFor } from '../lib/selectors'
import { useMask } from '../lib/store'
import { NO_CONNECT } from '../lib/timeouts'
import { VOICE_CHANNEL_FULL, voiceLimitReached } from '../lib/voice_capacity'
import type { DragSpec } from './drag'
import { useGuestMenu } from './guest_voice_menu'
import { MemberAvatar } from './p2p/p2p_badge'
import { ProfileButton } from './profile_card'
import { useShown } from './shown_user'
import { Masked } from './ui'
import { UserAvatar } from './user_avatar'
import { LiveBadge } from './voice_grid'
import { RoomEventLine } from './room/room_event_card'
import { VoiceStatusIcons } from './voice_status'
import { Inset, Row as Inline, Surface } from './layout'
import { sideSeatLook } from '../lib/controls'
import { SideRow, Pressable } from './controls'

type ShowShare = (seat: VoiceSeat) => void

function SeatBody({
  seat,
  face,
  name,
  profile,
  menu,
  showShare,
}: {
  seat: VoiceSeat
  face: React.ReactNode
  name: NameValue
  profile?: { user: UserRef; server: string }
  menu?: ((x: number, y: number) => void) | null
  // Opens the seat's share on the stage; null for a reader outside the room, who only sees it.
  showShare: ShowShare | null
}) {
  const say = useNameLabels()
  const live = (
    <LiveBadge
      size="sm"
      title={seat.self ? "You're sharing your screen" : 'Sharing their screen'}
    />
  )
  const person = (
    <Inline as="span" gap="sm" place="min-w-0 flex-1">
      <span
        data-speaking={seat.speaking || undefined}
        className={`flex shrink-0 rounded-full transition-shadow ${
          seat.speaking
            ? 'ring-2 ring-status-green ring-offset-1 ring-offset-surface-container-low'
            : ''
        }`}
      >
        {face}
      </span>
      <Name
        of={name}
        withUsername
        fit
        look={seat.speaking ? 'min-w-0 flex-1 truncate text-on-surface' : 'min-w-0 flex-1 truncate'}
      />
    </Inline>
  )
  return (
    <div
      className={`${sideSeatLook} flex-wrap`}
      data-voice-member={seat.face.kind === 'key' ? seat.face.name : undefined}
    >
      {profile ? (
        <ProfileButton {...profile} place="min-w-0 flex-1 self-stretch">
          {person}
        </ProfileButton>
      ) : menu ? (
        <Pressable
          {...longPress(menu)}
          onClick={e => {
            const bounds = e.currentTarget.getBoundingClientRect()
            menu(bounds.left + 24, bounds.bottom)
          }}
          aria-haspopup="menu"
          place="min-w-0 flex-1 self-stretch"
        >
          {person}
        </Pressable>
      ) : (
        person
      )}
      <VoiceStatusIcons
        status={seat.status}
        self={seat.self}
        size={14}
        variant="row"
        camera={seat.camera}
      />
      {seat.live &&
        (showShare ? (
          <Pressable
            label={
              seat.self
                ? notAName('Open your screen share')
                : labelWith`Open screen share from ${say(name)}`
            }
            onClick={() => showShare(seat)}
            place="shrink-0"
          >
            {live}
          </Pressable>
        ) : (
          live
        ))}
    </div>
  )
}

function AccountSeat({
  seat,
  username,
  server,
  showShare,
}: {
  seat: VoiceSeat
  username: string
  server: string
  showShare: ShowShare | null
}) {
  const user = useStore(s => userRefFor(s, username))
  const shown = useShown(user, server)
  const menu = useGuestMenu(server, username)
  const guest = isGuestName(username)
  return (
    <SeatBody
      seat={seat}
      name={personName(shown)}
      face={<UserAvatar person={shown} size={22} />}
      profile={guest ? undefined : { user, server }}
      menu={guest ? menu : null}
      showShare={showShare}
    />
  )
}

function VoiceCount({ count, limit }: { count: number; limit: number }) {
  if (!count && !limit) return null
  if (limit)
    return (
      <Surface
        as="span"
        aria-hidden
        title={`${count} of ${limit} connected`}
        pad="none"
        tone={voiceLimitReached(count, limit) ? 'error' : 'highest'}
        radius="full"
        text="2xs"
        look="overflow-hidden leading-4 font-medium tabular-nums"
        place="ml-auto max-w-full"
      >
        <Inline as="span" gap="none" wrap justify="center">
          <Inset as="span" pad="xs" inset="sides" place="shrink-0">
            {String(count).padStart(2, '0')}
          </Inset>
          <Inset as="span" pad="xs" inset="sides" place="shrink-0" look="voice-count-limit">
            {String(limit).padStart(2, '0')}
          </Inset>
        </Inline>
      </Surface>
    )
  return (
    <Surface
      as="span"
      aria-hidden
      title={`${count} in voice`}
      pad="xs"
      inset="sides"
      tone="highest"
      radius="full"
      text="2xs"
      ink="muted"
      look="leading-4 font-medium tabular-nums"
      place="ml-auto shrink-0"
    >
      {count}
    </Surface>
  )
}

function Row({
  voice,
  channel,
  own,
  menu,
  drag,
}: {
  voice: Voice
  channel: ChannelEntry
  own: boolean
  menu: (x: number, y: number, options?: ContextMenuOptions) => void
  drag?: DragSpec
}) {
  const place = usePlace()
  const stages = useFeature(stageFeature)
  const mask = useMask(own)
  const { connected, seats, off, userLimit, capacityBlocked } = useLive(voice.channel(channel.key))
  const can = useChannelCan(
    place,
    place?.kind === 'hostedServer' ? Number(channel.key) : channel.key
  )
  const why = connected
    ? null
    : (off ?? (!can.connect ? NO_CONNECT : capacityBlocked ? VOICE_CHANNEL_FULL : null))
  const locked = why !== null
  const say = useNameLabels()
  const header = channelHint(channel.name, own, say.hiding, channel.topic, why)
  const description = channel.topic?.trim() || why
  const hint =
    description && header ? header : connected ? 'Open voice channel' : 'Join voice channel'
  const showShare = (seat: VoiceSeat) => {
    if (
      isUnsupported(stages) ||
      !voice
        .channel(channel.key)
        .get()
        .seats.some(s => s.key === seat.key && s.live)
    )
      return
    const stage = stages.at(channel.key)
    const capture = stage.share(seat.key, seat.self, false).id
    if (!stage.state.get().joined || capture === null) return
    stage.preview.setState({ who: seat.key, capture }, true)
    voice.enter(channel.key)
  }
  const count = seats.length
  const occupancy = userLimit
    ? `, ${count} of ${userLimit} connected`
    : count
      ? `, ${count} connected`
      : ''
  return (
    <div data-drag-box className="flex flex-col rounded-lg">
      <Tooltip content={hint} side={channel.topic && !say.hiding ? 'right' : undefined}>
        <SideRow
          data-voice-channel={channel.name}
          label={notAName(
            `${connected ? 'Open' : 'Join'} voice channel${say.hiding ? '' : ` ${mask(channel.name)}`}${occupancy}${why !== null ? `. ${why}` : ''}`
          )}
          aria-disabled={locked || undefined}
          onClick={() => {
            if (!locked || why === VOICE_CHANNEL_FULL) voice.enter(channel.key)
          }}
          {...longPress((x, y) => menu(x, y, { header }), drag)}
          current={channel.active}
          place="group"
        >
          <Inline as="span" gap="xs" wrap lineGap="3xs" place="w-full">
            <Inline as="span" gap="xs" place="grow basis-20">
              <Volume2 size={16} className={`shrink-0 ${connected ? 'text-status-green' : ''}`} />
              <Covered what="channel" data-tip-text="" look="truncate">
                <Masked text={channel.name} own={own} />
              </Covered>
              {channel.private && <PrivateMark size={12} />}
            </Inline>
            <VoiceCount count={count} limit={userLimit} />
          </Inline>
        </SideRow>
      </Tooltip>
      {(place?.kind === 'hostedServer' || place?.kind === 'p2pRoom') && (
        <RoomEventLine place={place} channel={channel.key} />
      )}
      {seats.map(seat =>
        seat.face.kind === 'account' ? (
          <AccountSeat
            key={seat.key}
            seat={seat}
            showShare={connected ? showShare : null}
            username={seat.face.username}
            server={seat.face.server}
          />
        ) : (
          <SeatBody
            key={seat.key}
            seat={seat}
            name={
              seat.face.guest ? guestCalled(seat.face.name) : p2pName(seat.face.name, seat.self)
            }
            face={<MemberAvatar members={seat.face.of} ik={seat.face.ik} size={22} />}
            showShare={connected ? showShare : null}
            menu={voice.seatMenu ? (x, y) => voice.seatMenu?.(channel.key, seat.key, x, y) : null}
          />
        )
      )}
    </div>
  )
}

// A voice channel in the channel list of the server or room around it: the row joins it (or
// shows it when you are in it), and who is in it shows under it.
export function VoiceRow(props: {
  channel: ChannelEntry
  // The channel's name is your own text.
  own: boolean
  menu: (x: number, y: number, options?: ContextMenuOptions) => void
  drag?: DragSpec
}) {
  const here = useFeature(voiceFeature)
  return isUnsupported(here) ? null : <Row voice={here} {...props} />
}
