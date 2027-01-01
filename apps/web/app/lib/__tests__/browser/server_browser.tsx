import { createRoot } from 'react-dom/client'
import { ServerBrowser } from '../../../components/server_browser'
import { ServerPreviewEditor } from '../../../components/server_browser/editor'
import { ContextMenu } from '../../../components/context_menu'
import { Stack, Surface } from '../../../components/layout'
import { UnsavedBar, UnsavedProvider, unsavedEdits } from '../../../components/unsaved'
import { addAccount, addInstance } from '../../client/book'
import { registerAppActions } from '../../actions'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { loadPermissionRules } from '../../perms_load'
import { Secret } from '../../secret'
import type { PreviewLayout } from '../../server_browser/preview'
import type { Channel, Me, ServerDetail, ServerSummary } from '../../types'

await loadPermissionRules()
registerAppActions()

const shown = client.shown()
const summary = (name: string, display: string, over: Partial<ServerSummary> = {}) =>
  ({
    name,
    display_name: display,
    creator: 'reader',
    is_admin: true,
    banner_color: null,
    icon_image: null,
    icon_kind: 'identicon',
    name_color: null,
    profiles_mode: 'all',
    timed_out_remaining: null,
    timed_out_until: null,
    ...over,
  }) as ServerSummary
const channel = (id: number, name: string, kind: 'text' | 'voice' = 'text') =>
  ({
    id,
    name,
    kind,
    slowmode_seconds: 0,
    category_id: null,
    my_perms: null,
    topic: null,
  }) as Channel
const garden: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'about', audience: 'invite' },
    { kind: 'topics', audience: 'invite', tags: ['Seeds', 'Compost', 'Shade plants'] },
    { kind: 'note', audience: 'members', text: 'Plant swap on the first Saturday of the month' },
    { kind: 'members', audience: 'members' },
    { kind: 'online', audience: 'members' },
    { kind: 'channel', audience: 'members', id: '11' },
  ],
}
const detail = (s: ServerSummary, over: Partial<ServerDetail>) =>
  ({
    ...s,
    has_password: false,
    join_mode: 'name',
    listed: true,
    channels: [],
    categories: [],
    roles: [],
    role_limits: { held_above: [], channel_grants: [], channel_denies: [] },
    description: null,
    everyone_perms: 0n,
    guest_voice: false,
    hide_members: false,
    layout_version: 0,
    members_visible: true,
    member_count: 1,
    online_count: 1,
    my_perms: -1n,
    ...over,
  }) as unknown as ServerDetail
const servers = [
  summary('garden', 'Garden club', { description: 'Tips, swaps and photos from our plots.' }),
  summary('a-very-long-server-name-that-keeps-going', 'A very long server name that keeps going'),
  summary('reading', 'Reading room', { creator: 'someone', is_admin: false }),
  summary('quiet', 'Quiet'),
]
if (location.search === '?large')
  for (let i = servers.length; i < 500; i++) servers.push(summary('club-' + i, 'Club ' + i))
const me: Me = {
  username: 'reader',
  display_name: 'Reader',
  avatar_kind: 'identicon',
  avatar_color: null,
  banner_color: null,
  bio: null,
  is_site_admin: false,
  appear_offline: false,
  password_kind: 'text',
  servers,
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
shown.api.setToken(Secret.of('shown-token'))
shown.conn.ws.ensureConnected = () => {}
shown.store.setState(s => ({
  me,
  guest: false,
  view: { kind: 'channel', server: 'garden', channelId: 11 },
  servers: {
    garden: detail(servers[0], {
      description: 'Tips, swaps and photos from our plots.',
      channels: [channel(11, 'seed-swap'), channel(12, 'porch', 'voice')],
      member_count: 128,
      online_count: 17,
      preview: { revision: 3, layout: garden },
    }),
    [servers[1].name]: detail(servers[1], {
      description: 'A description long enough to wrap onto several lines of a narrow card. '.repeat(
        3
      ),
      channels: [channel(21, 'general')],
      member_count: 4096,
      online_count: 512,
    }),
    reading: detail(servers[2], { channels: [channel(31, 'general')], my_perms: 0n }),
  },
  reads: { ...s.reads },
}))
shown.identities.setAccount(me.username)
shown.credentialTarget = me.username
shown.store.setState({ token: Secret.of('fixture-token') })
const origin = shown.conn.origin
await client.updateBook(book =>
  addAccount(
    addInstance(book, { origin, id: 'shown', name: 'Shown' }),
    origin,
    { username: me.username, display: null, avatar: null, added: 1, connect: true, identities: [] },
    origin
  )
)

const edits = unsavedEdits()
document.addEventListener('toggle-streamer-mode', () =>
  client.device.applyAppearance({ streamer: !client.device.streamer })
)
const root = createRoot(document.body.appendChild(document.createElement('div')))
root.render(
  <AccountProvider session={shown}>
    <Stack gap="lg">
      <section aria-label="Server browser">
        <ServerBrowser back={() => document.body.setAttribute('data-back', '1')} />
      </section>
      <section aria-label="Server preview editor">
        <Surface tone="low" pad="md">
          <UnsavedProvider value={edits}>
            <ServerPreviewEditor />
          </UnsavedProvider>
          <UnsavedBar page={edits} />
        </Surface>
      </section>
    </Stack>
    <ContextMenu />
  </AccountProvider>
)
