import { createRoot } from 'react-dom/client'
import { useRef, useState } from 'react'
import { PushOffer } from '../../../components/push_device'
import SettingsMenu from '../../../components/settings_menu'
import ServerSettings from '../../../components/server_settings'
import { HostedChannelFeatures } from '../../../components/features_section'
import WebhooksDialog from '../../../components/webhooks_dialog'
import AuditLogDialog from '../../../components/audit_log'
import { OnboardingTour } from '../../../components/onboarding/tour'
import { TourCard } from '../../../components/onboarding/tour_card'
import { GuideEditor } from '../../../components/onboarding_join/editor'
import { JoinRules } from '../../../components/onboarding_join/steps'
import { PolicySummary } from '../../../components/settings/account_limits'
import { afterRegister, onboardingKey, parseOnboarding } from '../../onboarding'
import { readLocal } from '../../instances'
import { accountStorage } from '../../client/keys'
import { MotionHost } from '../../../components/motion_host'
import { ContextMenu } from '../../../components/context_menu'
import { ChannelSidebar } from '../../../components/channel_sidebar'
import { P2pServerSidebar } from '../../../components/p2p/p2p_server_view'
import { PlaceHeader } from '../../../components/server_header'
import { registerAppActions } from '../../actions'
import { channels } from '../../place/channels'
import { featureAt, isUnsupported } from '../../place/feature'
import { HostedServer, P2pRoom } from '../../place/place'
import { roomEvents } from '../../place/room_events'
import { constant } from '../../place/live'
import { P2pDialogs } from '../../../components/p2p/p2p_home'
import { Anchored, Dialog, Sheet, TopDialog, smallFieldCls } from '../../../components/ui'
import { Button, RadioRow, SwitchRow } from '../../../components/controls'
import { NameArea, NameInput, NameSelect } from '../../../components/name'
import { Stack, Surface } from '../../../components/layout'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import type { ServerView } from '../../p2p/server'
import { loadPermissionRules } from '../../perms_load'
import { NO_ABOUT } from '../../server_about'
import type { RChatState } from '../../store_types'
import type { Me, Member } from '../../types'
import { Secret } from '../../secret'

// The settings dialogs of one signed-in account over a stand-in app. The hash picks what opens:
// `settings[/section]`, `focus` (a button that opens Settings at the bio), `server` (as the owner),
// `server/member` (as a member whose permissions open no section), `p2p[/tab]` or `nested`.
// `?anim` forces animations on, `?device` uses the account default.
// The app sits below a 32px band, as in the desktop app.

await loadPermissionRules()
const shown = client.shown()
const [scene, part] = location.hash.slice(1).split('/')
// A member admin whose only permission, deleting messages, opens no section of its own.
const member: Member = {
  username: 'reader',
  display_name: 'Reader Person',
  avatar_kind: 'identicon',
  avatar_color: null,
  is_admin: true,
  is_creator: false,
  online: true,
  perms: 2n,
  role_ids: [],
  avatar_image: null,
  joined_via: null,
  invited_by: null,
  profile: null,
  timeout: null,
}
const members: RChatState['members'] =
  part === 'member' ? { garden: { list: [member], hasMore: false, loading: false, q: '' } } : {}
const me: Me = {
  username: 'reader',
  display_name: 'Reader Person',
  avatar_kind: 'identicon',
  avatar_color: null,
  banner_color: null,
  bio: null,
  is_site_admin: false,
  appear_offline: false,
  password_kind: 'text',
  servers: [
    {
      name: 'garden',
      display_name: 'Garden',
      creator: null,
      is_admin: part !== 'member',
      banner_color: null,
      icon_image: null,
      icon_kind: 'identicon' as const,
      name_color: null,
      profiles_mode: 'all' as const,
      timed_out_remaining: null,
      timed_out_until: null,
    },
  ],
  servers_more: false,
  servers_cursor: null,
  dms: [],
  dms_more: false,
  dms_cursor: null,
  avatar_image: null,
  can_create_servers: false,
  delete_at: null,
  has_password: false,
  password_temporary: null,
}
document.documentElement.style.setProperty('--safe-top', '32px')
shown.api.setToken(Secret.of('reader-token'))
shown.store.setState(s => ({
  // The introduction is offered only before joining a server or starting a real DM.
  me: scene === 'tour' ? { ...me, servers: [] } : me,
  guest: false,
  settings: {
    ...s.settings,
    p2p: true,
    onboarding: scene === 'tour',
    backup_phrase: scene === 'tour' ? part === 'phrase' : s.settings.backup_phrase,
  },
  settingsLoaded: true,
  readsReady: true,
  tour:
    scene === 'tour'
      ? (parseOnboarding(readLocal(accountStorage(shown.conn).key(onboardingKey(me.username)))) ??
        (part === 'new' || part === 'phrase' ? afterRegister() : null))
      : null,
  instanceHost: 'chat.a.test',
  anim: location.search.includes('device')
    ? s.anim
    : { ...s.anim, on: location.search.includes('anim'), motion: 'always' },
  servers: {
    garden: {
      name: 'garden',
      display_name: 'Garden',
      creator: 'reader',
      has_password: false,
      banner_color: null,
      name_color: null,
      channels: [
        {
          id: 1,
          name: 'general',
          kind: 'text',
          slowmode_seconds: 0,
          category_id: null,
          my_perms: null,
          topic: null,
        },
      ],
      roles: [],
      role_limits: { held_above: [], channel_grants: [], channel_denies: [] },
      member_count: 1,
      online_count: 1,
      categories: [],
      description: null,
      everyone_perms: 0n,
      guest_voice: false,
      hide_members: false,
      icon_image: null,
      icon_kind: 'identicon',
      join_mode: 'name',
      layout_version: 0,
      listed: false,
      members_visible: true,
      my_perms: 0n,
      my_profile: null,
      profiles_mode: 'all',
      public_read: null,
      read_only: [],
      roles_order_confirmed: false,
      roles_version: 0,
      seal: { forced: false, on: false },
      separators: [],
      upload_expiry: { mode: 'default' },
      upload_ttl: null,
    },
  },
  members,
  activeDialog:
    scene === 'settings'
      ? part
        ? { kind: 'settings', section: part as never }
        : { kind: 'settings' }
      : scene === 'server'
        ? { kind: 'server_settings', server: 'garden' }
        : null,
}))
if (scene === 'tour') shown.home.loadHome(me.username)
shown.identities.setAccount(me.username)
const identity = shown.identities.get()!

const room = 'book-room'
const view: ServerView = {
  id: room,
  name: 'Book club',
  color: null,
  about: NO_ABOUT,
  memberList: { hide: false, roles: null, channels: [] },
  colors: { banner: null, name: null },
  features: {},
  join: { mode: 'invite', listed: false, pw: null },
  pause: null,
  fileKeep: 0,
  hooks: [],
  outHooks: [],
  hooksManaged: false,
  visitors: { bridges: [], read: false, chat: false, voice: false, members: true },
  bridgesIn: [],
  frames: [],
  me: 'join',
  joining: false,
  owner: 'owner-key',
  owners: ['owner-key'],
  perms: -1,
  rank: [Infinity, ''],
  roles: [],
  everyone: 0,
  history: 'shared',
  profiles: 'all',
  changeProfile: true,
  profile: {},
  profileLock: { locked: false },
  store: { on: false, earlier: false },
  system: { ch: 'general', join: true, leave: true },
  systemPick: null,
  channels: [
    {
      id: 'general',
      name: 'general',
      kind: 'text',
      pos: 0,
      send: true,
      exempt: false,
      perms: 0n,
      over: {},
      everyoneSees: true,
      cat: null,
      sync: false,
    },
  ],
  categories: [],
  separators: [],
  rules: 4,
  members: [],
  online: 0,
  joined: 1,
  chans: {},
  seq: 0,
  gap: false,
  full: false,
  readOnly: null,
  voice: {},
  mods: [],
  reached: [],
  reapply: [],
  joinWait: null,
  conflict: false,
  syncing: null,
  checkpoint: null,
  upgraded: false,
  disputed: false,
  next: null,
  prev: null,
  carry: null,
  migrateDiff: null,
}
const openP2p = () => {
  identity.useP2p.setState(s => ({ ...s, servers: { ...s.servers, [room]: view } }))
  identity.p2p.openDialog(
    part ? { kind: 'server_settings', room, tab: part as never } : { kind: 'server_settings', room }
  )
}
if (scene === 'p2p') openP2p()
if (scene === 'sidebar') {
  const rows = Array.from({ length: 32 }, (_, i) => i + 1)
  const server = shown.store.getState().servers.garden
  shown.store.setState(s => ({
    settings: { ...s.settings, room_events: true },
    view:
      part === 'dm' ? { kind: 'dm', dmId: 1 } : { kind: 'channel', server: 'garden', channelId: 1 },
    servers: {
      garden: {
        ...server,
        banner_color: '#287c52',
        channels: rows.map(id => ({ ...server.channels[0], id, name: 'channel-' + id })),
      },
    },
    dms: rows.map(id => ({
      id,
      is_self: false,
      closed: false,
      friend: true,
      other: { ...me, username: 'reader' + id, display_name: 'Reader ' + id },
      last_message_at: id,
      last_message_id: id,
      seal: { forced: false, on: false },
    })),
  }))
  roomEvents(HostedServer.open(shown, 'garden')).state = constant({
    events: [],
    manageable: part === 'events' ? ['1'] : [],
    busy: false,
  })
  if (part === 'peer') {
    identity.useP2p.setState({
      enabled: true,
      me: view.owner,
      server: { room, ch: 'channel-1' },
      servers: {
        [room]: {
          ...view,
          channels: rows.map(i => ({
            ...view.channels[0],
            id: 'channel-' + i,
            name: 'channel-' + i,
            pos: i,
          })),
        },
      },
    })
  }
}
if (scene === 'menus') {
  registerAppActions()
  const server = {
    ...shown.store.getState().servers.garden,
    name: 'rchat',
    banner_color: '#64a1e5',
  }
  shown.store.setState({
    guest: part === 'guest',
    token: part === 'guest' ? null : Secret.of('reader-token'),
    me: part === 'guest' ? null : { ...me, servers: [{ ...me.servers[0], name: 'rchat' }] },
    servers: { rchat: server },
    view: { kind: 'channel', server: 'rchat', channelId: 1 },
  })
  identity.useP2p.setState({ enabled: true, me: view.owner, servers: { [room]: view } })
}
if (scene === 'enroll') identity.p2p.openDialog({ kind: 'enable' })
Object.assign(window, { fixture: { shown, identity, openP2p } })

function Fields() {
  const options = (
    <>
      <option>Private example name</option>
      <option>Private alternate name</option>
      <option disabled>Unavailable</option>
    </>
  )
  return (
    <Dialog title="Field samples" onClose={() => {}}>
      <Stack gap="md">
        <NameSelect aria-label="Standard">{options}</NameSelect>
        <NameSelect aria-label="Compact" className={smallFieldCls}>
          {options}
        </NameSelect>
        <NameSelect aria-label="Unavailable" disabled>
          {options}
        </NameSelect>
        <Surface tone="plain" pad="sm" look="stage">
          <NameSelect aria-label="Dark stage" className="bg-transparent">
            {options}
          </NameSelect>
        </Surface>
        <NameInput aria-label="Member" placeholder="Private placeholder" />
        <NameArea aria-label="Notes" defaultValue="Private notes" rows={3} />
        <div style={{ width: 160 }}>
          <SwitchRow label="Text-only channel" checked />
        </div>
        <Button place="w-full">Continue</Button>
      </Stack>
    </Dialog>
  )
}

function Groups() {
  return (
    <Dialog title="Group headings" onClose={() => {}}>
      <Stack gap="lg">
        <JoinRules
          config={{
            rules: { intro: 'Read these first', items: [{ id: 'kind', text: 'Be kind' }] },
          }}
        />
        <GuideEditor
          at={{ textChannels: () => [{ id: '1', name: 'general' }], wireId: Number }}
          config={{}}
          change={() => {}}
          disabled={false}
        />
        <PolicySummary
          policy={{
            label: null,
            message: null,
            restricted: [],
            values: { message_chars: 4000 },
            unenforceable: [],
            listed: { count: 0, items: [], more: false },
            auto_join: { count: 1, items: [{ key: 'garden', name: 'Garden' }], more: false },
            rev: 1,
          }}
        />
      </Stack>
    </Dialog>
  )
}

function AnchorSample() {
  const trigger = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  return (
    <>
      <Button ref={trigger} onClick={() => setOpen(value => !value)}>
        Open options
      </Button>
      {open && (
        <Anchored anchor={{ el: trigger }} label="Options" onClose={() => setOpen(false)} scroll>
          <Surface pad="sm" tone="plain">
            <Stack gap="md">
              <NameInput aria-label="Draft" />
              {Array.from({ length: 18 }, (_, index) => (
                <Button key={index}>Option {index + 1}</Button>
              ))}
            </Stack>
          </Surface>
        </Anchored>
      )}
    </>
  )
}

function Prompts() {
  const [open, setOpen] = useState(false)
  const [asking, setAsking] = useState(false)
  return (
    <Dialog title="Owner" onClose={() => setOpen(false)}>
      <Button
        onClick={() => {
          setOpen(true)
          setAsking(true)
        }}
      >
        Open prompts
      </Button>
      {asking && (
        <TopDialog label="Confirm" onTop onCancel={() => setAsking(false)}>
          <Button onClick={() => setAsking(false)}>Cancel</Button>
          <Button>Allow</Button>
        </TopDialog>
      )}
      {open && (
        <TopDialog label="Preview" onCancel={() => setOpen(false)}>
          <Button onClick={() => setOpen(false)}>Done</Button>
        </TopDialog>
      )}
    </Dialog>
  )
}

function Nested() {
  const [closed, setClosed] = useState(false)
  const [inner, setInner] = useState(false)
  const [sheet, setSheet] = useState(false)
  if (closed) return null
  return (
    <Dialog title="Outer" size="settings" onClose={() => setClosed(true)}>
      <Button onClick={() => setInner(true)}>Open inner</Button>
      <Button onClick={() => setSheet(true)}>Open sheet</Button>
      {inner && (
        <Dialog title="Inner" compact onClose={() => setInner(false)}>
          <RadioRow name="nested" checked label="Current" onChange={() => {}} />
          <RadioRow name="nested" checked={false} label="Other" onChange={() => {}} />
          <fieldset disabled>
            <Button>Disabled</Button>
          </fieldset>
          <div inert>
            <Button>Inert</Button>
          </div>
          <Button tabIndex={-1}>Skipped</Button>
        </Dialog>
      )}
      {sheet && (
        <Sheet aria-label="Options" onClose={() => setSheet(false)}>
          <Button>First</Button>
          <Button>Last</Button>
        </Sheet>
      )}
    </Dialog>
  )
}

function ServerMenus() {
  const hosted = featureAt(channels, HostedServer.open(shown, 'rchat'))
  const peer = featureAt(channels, P2pRoom.open(identity, room))
  if (isUnsupported(hosted) || isUnsupported(peer)) throw new Error('Missing channels')
  return (
    <div className="w-60">
      <PlaceHeader channels={hosted} />
      <PlaceHeader channels={peer} />
      <ContextMenu />
    </div>
  )
}

function Opener() {
  return (
    <Button
      data-opener
      onClick={() => shown.store.getState().openDialog({ kind: 'settings', focus: 'bio' })}
    >
      Open settings at the bio
    </Button>
  )
}

const root = createRoot(document.body.appendChild(document.createElement('main')))
root.render(
  <AccountProvider session={shown}>
    <MotionHost />
    <div className="fixed inset-x-0 top-app bottom-0 overflow-hidden bg-surface text-on-surface">
      {scene === 'sidebar' && (part === 'peer' ? <P2pServerSidebar /> : <ChannelSidebar />)}
      {scene === 'menus' && <ServerMenus />}
      <div className="grid grid-cols-3 gap-4 p-6">
        {scene === 'tour' && <TourCard />}
        {scene === 'tour' && (
          <Button
            onClick={() =>
              shown.store.getState().openDialog({ kind: 'settings', section: 'profile' })
            }
          >
            Open account settings
          </Button>
        )}
        {scene === 'focus' && <Opener />}
        {scene === 'anchor' && <AnchorSample />}
        {Array.from({ length: 24 }, (_, i) => (
          <div key={i} className="rounded-xl bg-primary-container p-4 text-on-primary-container">
            Channel {i}
          </div>
        ))}
      </div>
    </div>
    {scene === 'push' && <PushOffer />}
    {scene === 'tour' && <OnboardingTour />}
    <SettingsMenu />
    <ServerSettings />
    <HostedChannelFeatures />
    <WebhooksDialog />
    <AuditLogDialog />
    <P2pDialogs />
    {scene === 'nested' && <Nested />}
    {scene === 'prompts' && <Prompts />}
    {scene === 'fields' && <Fields />}
    {scene === 'groups' && <Groups />}
  </AccountProvider>
)
