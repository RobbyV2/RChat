import { loadPermissionRules } from '../../perms_load'
import { ready as cryptoReady } from '../../crypto/load'
import { ready as peerReady } from '../../p2p/core_load'
import { callSource } from '../helpers/call_source'
import SsoPage from '../../../sso/page'
import { setupCallControls } from './call_controls'
import { AppRouterContext } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { WifiOff } from 'lucide-react'
import { RelayPrompt } from '../../../components/relay_settings'
import { CallBanner } from '../../../components/voice_grid'
import { ConfirmDialog } from '../../../components/server_settings'
import { ContextMenu } from '../../../components/context_menu'
import { ActionToasts } from '../../../components/action_toasts'
import { Banner, BannerAction, BannerStack } from '../../../components/banner'
import { NoticeStack } from '../../../components/notice_stack'
import { UnreadBanner } from '../../../components/unread_banner'
import { Button } from '../../../components/controls'
import { ManualTime } from '../../clock'
import { setTime } from '../../platform/time'
import { ServerRail } from '../../../components/server_rail'
import { PaletteHost } from '../../../components/palette'
import { watchInstallOffer } from '../../../components/pwa_register'
import { ssoActions } from '../../sso_actions'
import { paletteCtx } from '../../actions/ctx'
import { registerAppActions } from '../../actions'
import { useSyncExternalStore } from 'react'
import { createRoot } from 'react-dom/client'
import { AppPreview } from '../../../components/app_preview'
import { P2pHome, P2pDialogs } from '../../../components/p2p/p2p_home'
import { ProviderButtons } from '../../../components/sso/provider_buttons'
import SettingsMenu from '../../../components/settings_menu'
import { ViewingPrompt } from '../../../components/viewing_prompt'
import { SwitcherDialog, AccountSwitcherTile } from '../../../components/account_switcher'
import { addAccount, addInstance } from '../../client/book'
import { useStore } from '../../store'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { AccountSession } from '../../client/session'
import { endpointsFrom, InstanceConnection } from '../../instances'
import type { Me } from '../../types'
import { Secret } from '../../secret'

await Promise.all([loadPermissionRules(), cryptoReady(), peerReady()])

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
shown.store.setState({ me, view: { kind: 'channel', server: 'garden', channelId: 1 } })
owner.store.setState({ me, view: { kind: 'channel', server: 'garden', channelId: 1 } })
shown.api.setToken(Secret.of('shown-token'))
owner.api.setToken(Secret.of('owner-token'))
for (const account of [shown, owner]) {
  account.store.setState(s => ({
    guest: false,
    settingsLoaded: true,
    policyPending: false,
    settings: { ...s.settings, p2p: true },
  }))
  account.identities.setAccount(me.username)
}

const events: string[] = []
function record(event: string) {
  events.push(event)
  document.body.dataset.events = JSON.stringify(events)
}
for (const account of [shown, owner]) {
  account.conn.ws.ensureConnected = () => {}
  account.conn.ws.sendVoice = message => {
    record(account.conn.host + ' ' + message.type)
    if (message.type === 'call_accept' || message.type === 'call_leave')
      queueMicrotask(() =>
        account.store.getState().applyWsEvent({
          type: 'call_state',
          dm_id: message.dm_id,
          dm_users: ['reader', 'peer'],
          from: 'peer',
          kind: 'rtc',
          video: false,
          state: message.type === 'call_accept' ? 'active' : 'ended',
          answered_at: null,
          call_id: null,
        })
      )
    return true
  }
  account.rtc.join = async () => record(account.conn.host + ' capture')
}
owner.store.setState({ openDm: async (id, nav = 'push') => record('owner DM ' + id + ' ' + nav) })

function ring() {
  if (!client.calls.current())
    void client.calls.request(callSource(shown, 'voice'), () => record('left shown call'))
  owner.store.setState({
    call: {
      dmId: 3,
      dmUsers: ['reader', 'peer'],
      state: 'ringing',
      from: 'peer',
      kind: 'rtc',
      video: false,
      since: null,
    },
  })
}
function promptBoth() {
  for (const account of [shown, owner])
    void account.relays
      .prompt('relay.' + account.conn.host)
      .then(answer => record(account.conn.host + ' ' + answer))
}
const callControls = setupCallControls(owner)
registerAppActions()
const router = {
  back() {},
  forward() {},
  refresh() {},
  push() {},
  replace() {},
  prefetch() {},
  bfcacheId: 'test',
}
function RotationFixture({ account }: { account: AccountSession }) {
  const token = useStore(s => s.token)
  if (!token)
    return (
      <ProviderButtons
        account={account}
        providers={[{ id: 'work', name: 'Work' }]}
        clientReturn={false}
        back="/"
        username={account.credentialTarget ?? null}
        divider={false}
        onSuccess={() => {}}
      />
    )
  return (
    <>
      <button onClick={() => void account.store.getState().checkSession()}>Check session</button>
      <SettingsMenu />
    </>
  )
}

function AccountDialogs() {
  const switcher = useStore(s => s.activeDialog?.kind === 'account_switcher')
  return (
    <>
      <SettingsMenu />
      {switcher && <SwitcherDialog initialManage={false} />}
    </>
  )
}

function RailFixture() {
  const current = useSyncExternalStore(client.subscribe, client.shown)
  return (
    <AccountProvider key={current.renderKey} session={current}>
      <PaletteHost />
      <ServerRail />
      <AccountDialogs />
    </AccountProvider>
  )
}

const savedAccount = (username: string) => ({
  username,
  display: null,
  avatar: null,
  added: 1,
  connect: true,
  identities: [],
})

function EnrollmentFixture() {
  return (
    <>
      <AccountSwitcherTile />
      <button
        onClick={() => shown.store.getState().openDialog({ kind: 'settings', section: 'p2p' })}
      >
        P2P settings
      </button>
      <P2pHome onMenu={() => {}} />
      <AccountDialogs />
      <P2pDialogs />
    </>
  )
}
function AccountMenu() {
  const open = useStore(s => s.contextMenu !== null)
  return (
    <div data-account-menu-open={open}>
      <ContextMenu />
    </div>
  )
}

const root = createRoot(document.body.appendChild(document.createElement('main')))
if (location.pathname === '/sso/') {
  shown.credentialTarget = me.username
  shown.store.setState({ me: null })
  shown.api.setToken(null)
  const sibling = new AccountSession(
    new InstanceConnection(endpointsFrom(shown.conn.origin, null)),
    undefined,
    undefined,
    me.username
  )
  sibling.socketAllowed = false
  root.render(
    <AppRouterContext.Provider
      value={{
        ...router,
        replace: () => {
          root.render(
            <AccountProvider session={client.shown()}>
              <SettingsMenu />
            </AccountProvider>
          )
        },
      }}
    >
      <SsoPage />
    </AppRouterContext.Provider>
  )
} else if (location.search.startsWith('?first-password')) {
  const sibling = location.search.includes('sibling')
  const target = sibling ? owner : shown
  const callback = sibling
    ? new AccountSession(new InstanceConnection(endpointsFrom(target.conn.origin, null)))
    : target
  target.store.setState({ me: null })
  target.credentialTarget = sibling ? me.username : undefined
  target.socketAllowed = false
  const exchange = callback.api.ssoExchange
  callback.api.ssoExchange = async () => ({
    kind: 'session',
    user: { ...me, has_password: false },
    token: 'fixture-token',
    end_session: false,
    to: null,
    confirmation: null,
    trust: null,
  })
  void callback.store
    .getState()
    .ssoExchange({ code: 'fixture', verifier: 'fixture' }, () => true)
    .then(() => {
      callback.api.ssoExchange = exchange
      if (sibling) callback.store.dispose()
      client.show(target, 'none')
      const ctx = paletteCtx(target.store.getState(), target)
      document.body.dataset.paletteLink = String(ssoActions[0].available(ctx))
      target.store.getState().openDialog({ kind: 'settings', section: 'profile' })
      root.render(
        <AccountProvider session={target}>
          {location.search.includes('rotation') ? (
            <RotationFixture account={target} />
          ) : (
            <SettingsMenu />
          )}
        </AccountProvider>
      )
    })
} else if (location.search === '?feedback') {
  const clock = new ManualTime()
  setTime(clock)
  Object.assign(window, { readFor: (ms: number) => clock.advance(ms) })
  root.render(
    <AccountProvider session={shown}>
      <Button
        onClick={() => {
          client.toasts.ok('Saved')
          client.toasts.fail('Could not save a second copy.')
        }}
      >
        Show results
      </Button>
      <ActionToasts />
      <Button
        onClick={() =>
          shown.store.getState().alertFrom({
            key: 'sample',
            actor: null,
            action: 'mentioned you',
            body: 'A long line of text '.repeat(32),
            name: 'Someone'.repeat(32),
            server: 'Garden',
            channel: 'general',
            dm: false,
            message: true,
            generic: 'Message',
            go: () => {},
          })
        }
      >
        Show notification
      </Button>
      <div className="relative">
        <UnreadBanner
          unread={{ count: 1, more: false, since: clock.now() }}
          onJump={() => {}}
          onMarkRead={() => {}}
        />
      </div>
      <div className="banner-stack">
        <BannerStack>
          <Banner
            tone="notice"
            icon={WifiOff}
            actions={<BannerAction onClick={() => {}}>Try again</BannerAction>}
          >
            Connection lost. Reconnecting...
          </Banner>
        </BannerStack>
        <NoticeStack sessions={[shown]} />
      </div>
    </AccountProvider>
  )
} else if (location.search === '?guest' || location.search === '?admin') {
  if (location.search === '?guest') {
    // The rail must work even before the current session has a saved account row.
    shown.store.setState({ me: null, guest: true })
    shown.api.setToken(null)
  } else {
    shown.store.setState({ me: { ...me, is_site_admin: true }, token: Secret.of('shown-token') })
    owner.store.setState({
      me: { ...me, username: 'member', display_name: 'Member' },
      token: Secret.of('owner-token'),
    })
    owner.identities.setAccount('member')
    client.book.setState({
      instances: [shown, owner].map(account => ({
        origin: account.conn.origin,
        id: account.conn.host,
        name: account.conn.host,
        accounts: [savedAccount(account.store.getState().me!.username)],
        guest: false,
      })),
    })
  }
  watchInstallOffer()
  root.render(
    <AppRouterContext.Provider
      value={{ ...router, replace: path => history.replaceState(null, '', path) }}
    >
      <RailFixture />
    </AppRouterContext.Provider>
  )
} else if (location.search === '?enrollment') {
  shown.store.setState({ token: Secret.of('fixture-token') })
  const origin = shown.conn.origin
  void Promise.resolve(
    client.updateBook(book =>
      addAccount(
        addInstance(book, { origin, id: 'enrollment', name: 'Shown' }),
        origin,
        savedAccount(me.username),
        origin
      )
    )
  ).then(() =>
    root.render(
      <AppRouterContext.Provider value={router}>
        <AccountProvider session={shown}>
          <EnrollmentFixture />
        </AccountProvider>
      </AppRouterContext.Provider>
    )
  )
} else
  root.render(
    <AccountProvider session={shown}>
      <ActionToasts />
      <button
        onClick={() => shown.store.getState().openDialog({ kind: 'settings', section: 'p2p' })}
      >
        P2P settings
      </button>
      <button
        onClick={() => owner.store.getState().openDialog({ kind: 'settings', section: 'sync' })}
      >
        Owner settings
      </button>
      <section aria-label="Shown account overlays">
        <AccountMenu />
        <AppPreview />
      </section>
      <button onClick={ring}>Ring owner</button>
      <button onClick={promptBoth}>Prompt both relays</button>
      <CallBanner />
      <RelayPrompt />
      <ViewingPrompt />
      <P2pDialogs />
      <SettingsMenu />
      <AccountProvider session={owner}>
        {callControls}
        <RelayPrompt />
        <ConfirmDialog />
        <SettingsMenu />
        <section aria-label="Owner account rail and overlays">
          <AppRouterContext.Provider value={router}>
            <ServerRail />
          </AppRouterContext.Provider>
          <AccountMenu />
          <AppPreview />
        </section>
      </AccountProvider>
    </AccountProvider>
  )
