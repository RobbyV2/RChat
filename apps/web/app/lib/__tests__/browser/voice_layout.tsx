import { createRoot } from 'react-dom/client'
import { callCaptions } from '../../../components/transcription/live'
import { ExpandedCallPane, VoiceGrid } from '../../../components/voice_grid'
import { VoiceInputSetting } from '../../../components/voice_input'
import { VoiceRow } from '../../../components/voice_row'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { loadPermissionRules } from '../../perms_load'
import { HostedDm, HostedServer } from '../../place/place'
import { Secret } from '../../secret'
import { ChannelPermBit as B, type ServerDetail, type ServerSummary } from '../../types'
import { reader } from './reader'

await loadPermissionRules()
const account = client.shown()
const mode = location.search.slice(1)
if (mode === 'settings') {
  // Exercise wrapping and alignment without reading any local device names.
  Object.defineProperty(navigator, 'mediaDevices', {
    value: {
      enumerateDevices: async () => [
        { kind: 'audioinput', deviceId: 'a', label: 'ConferenceRoomUSBMicrophone'.repeat(3) },
      ],
    },
  })
}
const dm = mode === 'dm'
const place = dm ? HostedDm.open(account, 1) : HostedServer.open(account, 'club')
const channel = {
  id: 1,
  name: 'Watch room',
  kind: 'voice' as const,
  my_perms: B.ViewChannels | B.Connect | B.Speak | B.Video,
  user_limit: mode === 'large' ? 10_000 : 1,
}
const club = { name: 'club', display_name: 'Club', is_admin: false } as ServerSummary
const joined = mode === 'stage' || mode === 'expanded' || mode === 'audience'
const leave = () => client.calls.current()?.release()
account.api.setToken(Secret.of('fixture-token'))
account.rtc.active = () => joined || dm
account.store.setState(s => ({
  me: { ...reader, servers: [club] },
  view: dm ? { kind: 'dm', dmId: 1 } : { kind: 'channel', server: club.name, channelId: 1 },
  servers: {
    club: { ...club, channels: [channel], roles: [], my_perms: 0n } as unknown as ServerDetail,
  },
  settings: { ...s.settings, room_events: true, video: true },
  discoverChannels: async () => {},
  voice: joined ? { server: club.name, channelId: 1 } : null,
  voiceUsers: { 1: joined ? [reader.username] : ['audit-owner'] },
  voiceAudio: { 1: { 'audit-owner': { muted: true, deafened: true, camera: true, screen: true } } },
  leaveVoice: leave,
  hangupCall: leave,
}))
if (dm)
  account.store.setState({
    dms: [
      {
        id: 1,
        other: { ...reader, username: 'audit-owner', display_name: 'Audit Caller' },
        is_self: false,
        closed: false,
        friend: true,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
    call: {
      dmId: 1,
      dmUsers: [reader.username, 'audit-owner'],
      state: 'active',
      kind: 'rtc',
      from: reader.username,
      video: false,
      since: Math.floor(Date.now() / 1000) - 200,
    },
  })
if (joined || dm) {
  const claim = await client.calls.request({ place }, () => {})
  if (mode === 'expanded' || dm) client.calls.expand(claim!)
  if (mode === 'audience') {
    account.store.setState({
      voiceStage: {
        1: {
          mode: 'stage',
          live: true,
          topic: 'Town hall',
          speakers: [],
          hands: [],
          muted: [],
          spotlight: [],
          event_id: null,
        },
      },
    })
    callCaptions(claim!).view.setState({ active: true, paused: true })
  }
}
createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AccountProvider session={account}>
    {mode === 'settings' ? (
      <VoiceInputSetting recordingTalk={false} onRecord={() => {}} />
    ) : mode === 'expanded' || dm ? (
      <ExpandedCallPane />
    ) : joined ? (
      <VoiceGrid place={place} channel="1" />
    ) : (
      <VoiceRow
        channel={{ ...channel, key: '1', private: true, connected: false, active: false }}
        own={false}
        menu={() => {}}
      />
    )}
  </AccountProvider>
)
