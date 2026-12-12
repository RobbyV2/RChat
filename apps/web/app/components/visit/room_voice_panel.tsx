'use client'
import { VoicePlayers } from '../voice_playback'
import { guestCalled, p2pName } from '../../lib/names'
import type { RoomVoiceSeat } from '../../lib/visit/room_voice'
import { voiceStatus, voiceStatusText } from '../../lib/voice_status'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { useDeviceMenu } from '../voice_devices'
import type { VoiceDevices } from '../../lib/voice_devices'
import { FieldError } from '../ui'

export const NO_GUEST_VOICE = 'Voice participation is unavailable.'

export function GuestMic({
  devices,
  muted,
  disabled,
  toggle,
}: {
  devices: VoiceDevices
  muted: boolean
  disabled: boolean
  toggle: () => void
}) {
  const menu = useDeviceMenu(devices, false)
  return (
    <>
      <Button
        variant="filled"
        disabled={disabled}
        onClick={toggle}
        {...menu.secondary('audioinput')}
      >
        {muted ? 'Unmute' : 'Mute'}
      </Button>
      {menu.arrow}
      {menu.panel}
      {menu.notice}
    </>
  )
}

// What a guest in a published P2P server's voice hears.
export function RoomVoiceAudio({ seat }: { seat: RoomVoiceSeat }) {
  const inVoice = seat.view(s => s.inVoice)
  seat.view(s => s.tick)
  seat.view(s => s.users)
  if (!inVoice) return null
  return <VoicePlayers devices={seat.devices} audible={seat.audible()} />
}

// A voice channel of a published P2P server as a guest takes part in it: who is there while it
// is in, and its controls. `can`: the guest may join it.
export function RoomVoicePanel({
  seat,
  me,
  publication,
  ch,
  can,
}: {
  seat: RoomVoiceSeat
  me: string | null
  publication: string
  ch: string
  can: boolean
}) {
  const v = seat.view(s => s)
  const here = v.at?.publication === publication && v.at.ch === ch
  const status = (id: string, muted: boolean, deafened: boolean, silenced: boolean) => {
    const own = id === me
    const peer = own ? undefined : seat.rtc.peer(id)
    const { mic, sound } = voiceStatusText(
      voiceStatus({
        self: own,
        selfAudio: { muted: v.muted, deafened: false, restoreMute: false },
        live: peer ? { muted: peer.muted } : null,
        roster: { muted, deafened },
        forced: silenced || (own && v.hushed) ? (own ? 'staff' : 'timeout') : null,
      }),
      own
    )
    return [mic, sound].filter((t): t is string => t !== null)
  }
  return (
    <Stack gap="md" align="start" data-visit-voice={ch}>
      {here && v.inVoice && (
        <Stack as="ul" gap="2xs" aria-label="In voice">
          {v.users.map(u => (
            <li key={u.id} className="break-words text-sm" data-voice-user={u.name}>
              <Name of={u.guest ? guestCalled(u.name) : p2pName(u.name)} />
              {u.id === me ? ' (you)' : ''}
              {status(u.id, u.muted === true, u.deafened === true, u.silenced === true).map(
                text => ` · ${text}`
              )}
            </li>
          ))}
        </Stack>
      )}
      {here && (v.inVoice || v.joining) ? (
        <Row gap="sm" wrap>
          <GuestMic
            devices={seat.devices}
            muted={v.muted}
            disabled={!v.inVoice || v.hushed}
            toggle={() => seat.toggleMute()}
          />
          <Button onClick={() => seat.leave()}>{v.joining ? 'Cancel' : 'Leave voice'}</Button>
        </Row>
      ) : can ? (
        <Button variant="filled" onClick={() => void seat.join(publication, ch)}>
          Join voice
        </Button>
      ) : (
        <p className="text-sm text-on-surface-variant">{NO_GUEST_VOICE}</p>
      )}
      <FieldError message={here || !v.at ? v.error : null} />
    </Stack>
  )
}
