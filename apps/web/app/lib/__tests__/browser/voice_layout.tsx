import { createRoot } from 'react-dom/client'
import { AppRouterContext } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { Banners } from '../../../components/banners'
import { ChannelSidebar } from '../../../components/channel_sidebar'
import MemberSidebar from '../../../components/member_sidebar'
import { MessagePane } from '../../../components/message_pane'
import { PhoneNavigation } from '../../../components/phone_navigation'
import { ServerRail } from '../../../components/server_rail'
import { Overlay } from '../../../components/ui'
import ViewportHeight from '../../../components/viewport_height'
import { callCaptions } from '../../../components/transcription/live'
import { ExpandedCallPane, VoiceGrid } from '../../../components/voice_grid'
import { VoiceInputSetting } from '../../../components/voice_input'
import { VoiceRow } from '../../../components/voice_row'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { GUESTS_NO_VOICE } from '../../guest_voice'
import { loadPermissionRules } from '../../perms_load'
import { HostedDm, HostedServer } from '../../place/place'
import { Secret } from '../../secret'
import { ChannelPermBit as B, type ServerDetail, type ServerSummary } from '../../types'
import { useMedia } from '../../use_media'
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
const guest = mode === 'guest'
const shell = guest || mode === 'empty' || mode === 'joined' || mode === 'text'
const place = dm ? HostedDm.open(account, 1) : HostedServer.open(account, 'club')
const channel = {
  id: 1,
  name: 'Watch room',
  kind: 'voice' as const,
  category_id: null,
  slowmode_seconds: 0,
  my_perms: B.ViewChannels | B.Connect | B.Speak | B.Video | B.SendMessages,
  user_limit: mode === 'large' ? 10_000 : 1,
}
const club = { name: 'club', display_name: 'Club', is_admin: false } as ServerSummary
const joined = mode === 'stage' || mode === 'expanded' || mode === 'audience' || mode === 'joined'
const leave = () => client.calls.current()?.release()
account.api.setToken(Secret.of('fixture-token'))
account.rtc.active = () => joined || dm
account.store.setState(s => ({
  me: guest ? null : { ...reader, servers: [club] },
  guest,
  guestVoiceName: guest ? '@guest:reader' : null,
  error: guest ? GUESTS_NO_VOICE : null,
  view: dm ? { kind: 'dm', dmId: 1 } : { kind: 'channel', server: club.name, channelId: 1 },
  servers: {
    club: {
      ...club,
      channels: [mode === 'text' ? { ...channel, kind: 'text', name: 'General' } : channel],
      roles: [],
      my_perms: 0n,
      categories: [],
      separators: [],
      read_only: [],
      layout_version: 0,
      everyone_perms: 0n,
    } as unknown as ServerDetail,
  },
  settings: { ...s.settings, room_events: true, video: true },
  discoverChannels: async () => {},
  voice: joined ? { server: club.name, channelId: 1 } : null,
  voiceUsers: { 1: joined ? [reader.username] : shell ? [] : ['audit-owner'] },
  voiceAudio: { 1: { 'audit-owner': { muted: true, deafened: true, camera: true, screen: true } } },
  leaveVoice: leave,
  hangupCall: leave,
}))
if (mode === 'text')
  account.store.setState({
    messages: {
      c1: [
        {
          id: 1,
          channel_id: 1,
          dm_id: null,
          thread_root_id: null,
          author: reader,
          content: 'A long conversation should scroll inside the message list.\n'.repeat(45),
          created_at: 1,
          reply_count: 0,
          media: null,
          embeds: [],
          kind: 'user',
          call: null,
          edited_at: null,
          expires_at: null,
          forward: null,
          pin_message_id: null,
          pinned_at: null,
          poll: null,
          reply_to: null,
          webhook: null,
        },
      ],
    },
  })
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
const router = {
  back() {},
  forward() {},
  refresh() {},
  push() {},
  replace() {},
  prefetch() {},
  bfcacheId: 'test',
}
function Shell() {
  const narrow = useMedia('(width < 48rem)')
  return (
    <AppRouterContext.Provider value={router}>
      <ViewportHeight />
      <div data-phone-shell className="flex h-app flex-col overflow-hidden safe-x">
        {narrow && <PhoneNavigation id="phone" page="home" show={() => {}} />}
        <div className="flex min-h-0 flex-1 overflow-hidden">
          <div data-shell-nav className="relative hidden h-full md:flex">
            <ServerRail />
            <ChannelSidebar />
          </div>
          <MessagePane onMenu={() => {}} onMembers={() => {}} />
          {guest && (
            <div className="relative hidden h-full lg:flex">
              <MemberSidebar />
            </div>
          )}
        </div>
      </div>
      {guest ? (
        <Banners />
      ) : (
        <Overlay data-test-layer="" backdrop="none" onClose={() => {}}>
          {null}
        </Overlay>
      )}
    </AppRouterContext.Provider>
  )
}
createRoot(document.body.appendChild(document.createElement(shell ? 'div' : 'main'))).render(
  <AccountProvider session={account}>
    {shell ? (
      <Shell />
    ) : mode === 'settings' ? (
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
