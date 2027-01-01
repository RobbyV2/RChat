import { createRoot } from 'react-dom/client'
import { AppRouterContext } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { InstanceTag } from '../../../components/account_tag'
import { Badge, Pill } from '../../../components/controls'
import { HomePage } from '../../../components/home'
import { MessagePane } from '../../../components/message_pane'
import { ForwardCard } from '../../../components/forwards'
import { KeyAvatar } from '../../../components/p2p/key_avatar'
import { UserAvatar } from '../../../components/user_avatar'
import { PollCard } from '../../../components/poll_card'
import { RemoteServers } from '../../../components/remote/servers'
import { WordGrid } from '../../../components/word_grid'
import ThreadPanel from '../../../components/thread_panel'
import { ContextMenu } from '../../../components/context_menu'
import { PaletteHost } from '../../../components/palette'
import { useAppKeys } from '../../../components/app_keys'
import { legacyMask } from '../../channel_perms'
import { loadPermissionRules } from '../../perms_load'
import { client } from '../../client/client'
import { AccountProvider, useLiveSessions } from '../../client/react'
import { AccountSession } from '../../client/session'
import { endpointsFrom, InstanceConnection } from '../../instances'
import { pictured } from '../../people'
import { Secret } from '../../secret'
import { channelTarget } from '../../viewing'
import { openPollFromPalette } from '../../palette_store'
import { ChannelPermBit, Perm, type BulkJob, type Me, type Message } from '../../types'
import { ops } from '../../api/gen'
import { answerOp } from '../helpers/api_stub'

await loadPermissionRules()

const shown = client.shown()
const owner = new AccountSession(new InstanceConnection(endpointsFrom('https://owner.test', null)))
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
  servers: [
    {
      name: 'garden',
      display_name: 'Garden',
      creator: null,
      is_admin: false,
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
const root: Message = {
  id: 12,
  expires_at: null,
  channel_id: 1,
  dm_id: null,
  thread_root_id: null,
  author: me,
  content: 'Root message',
  created_at: 1,
  reply_count: 1,
  media: null,
  embeds: [],
  kind: 'user',
  call: null,
  edited_at: null,
  forward: null,
  pin_message_id: null,
  pinned_at: null,
  poll: null,
  reply_to: null,
  webhook: null,
}
const job: BulkJob = {
  id: 6,
  scope: 'c1',
  status: 'running',
  deleted: 1,
  skipped: 0,
  estimate: 4,
  created_at: 1,
  finished_at: null,
  error: null,
}
const reply = { ...root, id: 13, thread_root_id: root.id, reply_count: 0, content: 'Thread reply' }
let finishPost = () => {}
for (const account of [shown, owner]) {
  account.store.setState({
    me,
    view: { kind: 'channel', server: 'garden', channelId: 1 },
    panel: { kind: 'thread', root },
    servers: {
      garden: {
        categories: [],
        description: null,
        everyone_perms: 0n,
        guest_voice: false,
        hide_members: false,
        join_mode: 'name' as const,
        layout_version: 0,
        listed: false,
        members_visible: false,
        my_perms: legacyMask(
          false,
          account === owner ? Perm.PinMessages | Perm.MentionEveryone : 0n
        ),
        my_profile: null,
        public_read: null,
        role_limits: { channel_denies: [], channel_grants: [], held_above: [] },
        roles_order_confirmed: false,
        roles_version: 0,
        seal: { forced: false, on: false },
        separators: [],
        upload_expiry: { mode: 'default' as const },
        upload_ttl: null,
        ...me.servers[0],
        channels: [
          {
            id: 1,
            name: 'chat',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
        read_only: account === shown ? [1] : [],
        roles: [],
        has_password: false,
        name_color: null,
        banner_color: null,
        member_count: 1,
        online_count: 1,
      },
    },
    messages: { c1: [root], t12: [reply] },
    bulkJobs: { c1: job },
  })
  answerOp(account.api, ops.cancel_job, a =>
    (async id => {
      document.body.dataset.cancel = [account.conn.host, id].join('/')
      return { ...job, status: 'cancelled' as const }
    })(a.path.id)
  )
  account.api.sendThreadMessage = async id => {
    document.body.dataset.post = [account.conn.host, 'thread', id].join('/')
    return new Promise(resolve => {
      finishPost = () => resolve(reply)
    })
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
const controls = {
  refreshSource: () => {
    const garden = shown.store.getState().servers.garden
    const channels = garden.channels.map(c => ({ ...c, followers: (c.followers ?? 0) + 1 }))
    shown.store.setState({ servers: { garden: { ...garden, channels } } })
  },
  hidePictures: () => shown.store.setState({ avatarMode: 'builtin' }),
  finishPost: () => finishPost(),
  disposeOwner: () => owner.store.dispose(),
  replacePoll: () => openPollFromPalette({ kind: 'channel', id: 1 }, shown),
  actor: () => client.palette.store.getState().actor?.conn.host ?? null,
  dialog: () => shown.store.getState().activeDialog?.kind,
  selected: () =>
    [shown, owner].map(account => {
      const sel = account.store.getState().selection
      return sel
        ? { scope: sel.scope, ids: [...sel.ids], all: sel.all, ranging: sel.ranging }
        : null
    }),
  channelFeatures(choices: Record<string, boolean>) {
    const state = owner.store.getState()
    const channel = state.servers.garden.channels.find(ch => ch.id === 1)!
    state.applyWsEvent({
      type: 'channel_updated',
      server: 'garden',
      channel: { ...channel, features: Object.entries(choices).map(([key, on]) => ({ key, on })) },
    })
  },
  noteTyping() {
    owner.store.getState().applyWsEvent({
      type: 'typing',
      server: 'garden',
      channel_id: 1,
      dm_id: null,
      dm_users: null,
      scope: 'c1',
      username: 'guest_typer',
      display_name: 'Guest typer',
      until: 100,
    })
  },
  rootPicture(on: boolean) {
    const s = owner.store.getState()
    const picture: Message['media'] = {
      id: 'picture',
      filename: 'cat.png',
      kind: 'server',
      hoster: null,
      expires_at: null,
      size: null,
      mime: 'image/png',
      removed: false,
      removed_by_author: false,
      placeholder: null,
      spoiler: false,
      alt: 'A cat',
      sha256: null,
    }
    owner.store.setState({
      messages: {
        ...s.messages,
        c1: s.messages.c1.map(m => (m.id === root.id ? { ...m, media: on ? picture : null } : m)),
      },
    })
  },
  writable(ownerCanWrite: boolean) {
    for (const account of [shown, owner]) {
      const server = account.store.getState().servers.garden
      account.store.setState({
        servers: {
          garden: { ...server, read_only: (account === owner) === ownerCanWrite ? [] : [1] },
        },
      })
    }
  },
  guard(kind: 'confirm' | 'preview' | 'viewing' | null) {
    owner.store.setState({ confirm: null, activeDialog: null })
    owner.viewing.cancelViewing()
    const s = owner.store.getState()
    if (kind === 'confirm')
      s.askConfirm({ title: 'Proceed?', confirm: 'OK', body: '', action() {} })
    if (kind === 'preview') s.openDialog({ kind: 'app_preview', server: 'garden' })
    if (kind === 'viewing') {
      const target = channelTarget(
        me.username,
        'instance',
        'garden',
        { ...s.servers.garden.channels[0], id: 999 },
        owner.conn
      )
      owner.viewing.markPersonally(target, true)
      void owner.viewing.requestViewing(target)
    }
  },
}
declare global {
  interface Window {
    accountControls: typeof controls
  }
}
window.accountControls = controls

const accounts = location.search === '?accounts'
const forwarded = location.search === '?forward'
if (forwarded) {
  let count = 0
  answerOp(shown.api, ops.message_lookup, () => {
    document.body.dataset.lookups = String(++count)
    return { channel_id: 1, server: 'garden', dm_id: null, shown: null, thread_root_id: null }
  })
}
const remote = location.search === '?remote'
const avatars = location.search === '?avatars'
const upload = '0123456789abcdef'.repeat(2)
if (avatars) {
  const self = { ...me, avatar_image: upload }
  shown.store.setState(s => ({
    me: self,
    view: { kind: 'dm', dmId: 1 },
    messages: { d1: [] },
    panel: null,
    settings: { ...s.settings, profile_pictures: true },
    dms: [
      {
        id: 1,
        other: self,
        is_self: true,
        closed: false,
        friend: false,
        last_message_at: null,
        last_message_id: null,
        seal: { forced: false, on: false },
      },
    ],
  }))
}
const place = { host: 'owner.test', server: 'garden' }
if (remote) {
  const garden = owner.store.getState().servers.garden
  const my_perms =
    ChannelPermBit.ViewChannels |
    ChannelPermBit.SendMessages |
    ChannelPermBit.AttachFiles |
    ChannelPermBit.CreatePolls
  shown.store.setState(s => ({
    settings: { ...s.settings, fed: true, fed_servers_out: 'any', asset_uploads: true },
  }))
  answerOp(shown.api, ops.remote_servers, () => ({
    items: [
      {
        ...place,
        state: 'active',
        reason: null,
        joined_at: 1,
        channels: null,
        mentions: null,
        unread: null,
      },
    ],
    next: null,
  }))
  answerOp(shown.api, ops.remote_server, () => ({
    ...garden,
    channels: [
      { ...garden.channels[0], my_perms },
      { ...garden.channels[0], my_perms, id: 2, name: 'news' },
    ],
  }))
  answerOp(shown.api, ops.remote_messages, () => [])
  answerOp(shown.api, ops.remote_pins, () => [{ ...root, pinned_at: 1 }])
  answerOp(shown.api, ops.remote_thread, () => [reply])
}
const ranking: Message = {
  ...root,
  kind: 'poll',
  poll: {
    kind: 'ranked',
    question: 'Lunch?',
    options: [
      { id: 1, text: 'Soup', emoji: null },
      { id: 2, text: 'Salad', emoji: null },
    ],
    anonymous: false,
    show_results: 'always',
    min_choices: 1,
    max_choices: 2,
    allow_change: true,
    allow_add: false,
    closed: false,
    closes_at: null,
    scale: null,
    voters: 0,
    results: null,
    mine: null,
  },
}
if (accounts) {
  const sessions = [shown, owner]
  client.book.setState({
    instances: sessions.map(({ conn }) => ({
      origin: conn.origin,
      name: conn.host,
      id: conn.host,
      guest: false,
      accounts: [
        {
          username: me.username,
          display: me.display_name,
          avatar: null,
          connect: true,
          added: 1,
          identities: [],
        },
      ],
    })),
  })
  for (const account of sessions)
    account.store.setState({
      token: Secret.of('fixture-' + account.conn.host),
      view: null,
      readsReady: true,
      reads: { c1: { lastRead: 1, latest: 2, server: 'garden' } },
      pings: {
        c1: {
          scope: 'c1',
          server: 'garden',
          bulk: account === shown ? 1 : 12,
          bulkUntil: 2,
          ids: [],
        },
        d1: { scope: 'd1', server: null, bulk: account === shown ? 7 : 100, bulkUntil: 2, ids: [] },
      },
    })
}

function Fixture() {
  useAppKeys()
  const live = useLiveSessions()
  return (
    <AccountProvider session={shown}>
      <PaletteHost />
      {live.includes(owner) && (
        <AccountProvider session={owner}>
          <section aria-label="Home">
            <HomePage onMenu={() => {}} />
          </section>
          <section aria-label="Messages">
            <MessagePane onMenu={() => {}} onMembers={() => {}} />
          </section>
          <ThreadPanel />
          <ContextMenu />
        </AccountProvider>
      )}
    </AccountProvider>
  )
}
createRoot(document.body.appendChild(document.createElement('main'))).render(
  <AppRouterContext.Provider value={router}>
    {forwarded ? (
      <AccountProvider session={shown}>
        <ForwardCard
          canDelete={false}
          m={{
            ...root,
            channel_id: null,
            dm_id: 3,
            forward: {
              source_id: 17,
              created_at: 1,
              author: me,
              dropped: null,
              origin: null,
              origin_channel_id: null,
              origin_channel: null,
              origin_server: null,
              origin_server_channel: null,
            },
          }}
        />
      </AccountProvider>
    ) : avatars ? (
      <AccountProvider session={shown}>
        <div className="flex items-center" data-avatar-samples>
          <span>
            <UserAvatar
              person={pictured('reader', { kind: 'color', color: '#123456', image: upload }, 'own')}
              size={28}
            />
          </span>
          <span>
            <KeyAvatar
              person={pictured('peer', { kind: 'color', color: '#123456' }, 'contact')}
              size={28}
            />
          </span>
          <span>
            <KeyAvatar person={pictured('peer', null, 'contact')} size={28} />
          </span>
        </div>
        <MessagePane onMenu={() => {}} onMembers={() => {}} />
      </AccountProvider>
    ) : remote ? (
      <AccountProvider session={shown}>
        <RemoteServers request={{ kind: 'remote_servers', place }} />
      </AccountProvider>
    ) : accounts ? (
      <AccountProvider session={shown}>
        <HomePage onMenu={() => {}} />
        <div data-sample-badges className="flex h-10 items-center gap-1">
          <Badge>{1}</Badge>
          <Badge tone="primary">{12}+</Badge>
          <Pill>GIF</Pill>
          <InstanceTag name="Reader" origin={shown.conn.origin} />
        </div>
        <div data-sample-choices>
          <WordGrid words={['sky']} selected={['sky']} onChange={() => {}} />
          <PollCard m={ranking} canVote />
        </div>
      </AccountProvider>
    ) : (
      <Fixture />
    )}
  </AppRouterContext.Provider>
)
