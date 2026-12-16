import { useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Button } from '../../../components/controls'
import { FxLayer, FxProvider, useFx, useFxHost } from '../../../components/fx/fx_layer'
import { FxShell, useFunCommands } from '../../../components/fx/fx_shell'
import { StyleNotice } from '../../../components/fx/style_settings'
import { HomeGreeting, NewYearTimer } from '../../../components/fx/fun_moments'
import { RetroButtonWall } from '../../../components/fx/retro_button_wall'
import { paletteCtx } from '../../actions/ctx'
import { allActions, runAction } from '../../actions/registry'
import { client } from '../../client/client'
import { AccountProvider } from '../../client/react'
import { fxPolicy } from '../../fx/access'
import { createFxTab } from '../../fx/tab'
import { loadPermissionRules } from '../../perms_load'
import { constant } from '../../place/live'
import { HostedDm } from '../../place/place'
import type { Message } from '../../types'
import { reader } from './reader'

// The place's switch is read through the shared feature rules.
await loadPermissionRules()
const account = client.shown()
account.store.setState({ guest: false, me: reader, adminPage: null })
const place = HostedDm.open(account, 2)
const policy = constant(fxPolicy({}, {}))
const tab = createFxTab()
let shared = false
Object.defineProperty(account.rtc, 'sharing', { get: () => shared })

async function sharing() {
  if (!client.calls.current()) await client.calls.request({ place }, () => {})
  shared = !shared
  account.store.setState(s => ({ rtcTick: s.rtcTick + 1 }))
}

const message: Message = {
  id: 7,
  channel_id: null,
  dm_id: 2,
  thread_root_id: null,
  author: reader,
  content: 'congrats',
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
}
const ctx = () => paletteCtx(account.store.getState(), account)
const action = (id: string) => {
  void runAction(id, ctx())
}

function HostMarker() {
  const host = useFxHost()
  return host ? <span data-registered={host.handle.area} /> : null
}

function Controls() {
  const fx = useFx()
  const keys = useFunCommands()
  const [home, setHome] = useState(false)
  const [answer, report] = useState('')
  if (!keys || !fx) return <p>Waiting for controls</p>
  return (
    <>
      <header>
        <NewYearTimer />
      </header>
      <Button onClick={keys.logoClick}>Logo</Button>
      <Button onClick={e => keys.ownAvatarClick(e.currentTarget)}>My avatar</Button>
      <Button onClick={() => action('fx.rain')}>Rain</Button>
      <Button onClick={() => action('settings_fun')}>Settings</Button>
      <Button onClick={sharing}>Share</Button>
      <Button onClick={() => setHome(!home)}>Change view</Button>
      <Button onClick={() => account.lifetime.endSession()}>End session</Button>
      <Button
        onClick={() => {
          tab.arrivals.message({ place, source: 'hosted', message, via: 'ack', key: 'd2' })
        }}
      >
        Acknowledge
      </Button>
      <Button onClick={() => action('fx.toggle')}>Toggle effects</Button>
      <div role="tablist" aria-label="Controls">
        <Button role="tab" aria-selected="true">
          Example tab
        </Button>
      </div>
      <input
        aria-label="Query"
        onKeyDown={e => {
          if (e.key === 'Enter')
            report(keys.enter(ctx(), e.currentTarget.value) ? 'matched' : 'none')
        }}
      />
      <output data-query-result="">{answer}</output>
      <output data-hidden-actions="">{allActions().filter(a => a.egg).length}</output>
      <StyleNotice />
      {home ? (
        <FxLayer area="home" place={null} empty={false}>
          <HostMarker />
          <HomeGreeting />
          <RetroButtonWall
            kind="profile"
            profile={{ createdAt: 1_600_000_000, now: 1_800_000_000, friend: true }}
            vintage={tab.style.read().style === 'vintage'}
            moments={tab.enabled('moments')}
          />
        </FxLayer>
      ) : (
        <FxLayer area="list" place={place} draftKey="d2" atBottom={() => true}>
          <HostMarker />
          <div data-row="" data-mid={message.id}>
            {message.content}
          </div>
        </FxLayer>
      )}
      <textarea data-composer="hosted" aria-label="Message" />
    </>
  )
}

function Fixture() {
  const root = useRef<HTMLElement>(null)
  return (
    <AccountProvider session={account}>
      <FxProvider tab={tab} account={account} policy={policy}>
        <main ref={root}>
          <FxShell root={root} projects={[{ name: 'react', license: 'MIT' }]}>
            <Controls />
          </FxShell>
        </main>
      </FxProvider>
    </AccountProvider>
  )
}
createRoot(document.body.appendChild(document.createElement('div'))).render(<Fixture />)
