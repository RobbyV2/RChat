'use client'

import { useState } from 'react'
import { useStore } from '../lib/client/react'
import { ask, ops } from '../lib/asks'
import { webProxy } from '../lib/net/browser'
import { inShell } from '../lib/platform'
import { Covered } from './covered'
import { Button } from './controls'
import { Row } from './layout'
import { Loaded, useAccountRequest } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { PageGroups, PageRow } from './settings_page'
import { DeviceProxy } from './network_editor'
import { AddressCardCheck } from './address_card'
import { MeshSettings } from './mesh_settings'

function Address() {
  const load = useAccountRequest(() => ask.call(ops.network_self, {}), [])
  return (
    <Loaded load={load} what="your network address">
      {seen => (
        <div role="status" className="text-sm wrap-anywhere">
          <Covered as="code" what="address">
            {seen.client_address}
          </Covered>
          {' · '}
          {seen.family === 'ipv6' ? 'IPv6' : 'IPv4'}
          {' · '}
          {seen.via === 'trusted_proxy' ? 'Reported by a trusted proxy' : 'Seen by the instance'}
        </div>
      )}
    </Loaded>
  )
}

function AddressCheck() {
  const requested = useStore(
    s => s.activeDialog?.kind === 'settings' && s.activeDialog.focus === 'network_check'
  )
  const [check, setCheck] = useState(requested ? 1 : 0)
  return (
    <PageRow id="user_network_check">
      <SettingNotes>
        <p className="text-sm text-on-surface-variant">
          Show the IP address your chat service sees. Anyone looking at your screen will see it too.
        </p>
        {check > 0 && <Address key={check} />}
        <Row gap="sm" wrap>
          <Button onClick={() => setCheck(n => n + 1)}>{check ? 'Check again' : 'Check'}</Button>
          {check > 0 && <Button onClick={() => setCheck(0)}>Hide address</Button>}
        </Row>
      </SettingNotes>
    </PageRow>
  )
}

function BrowserProxy() {
  const [saved] = useState(() => webProxy.read())
  const [on, setOn] = useState(saved)
  const [failed, setFailed] = useState(false)
  const apply = () => {
    if (!webProxy.write(on) || webProxy.read() !== on) {
      setFailed(true)
      return
    }
    window.location.reload()
  }

  return (
    <PageRow id="user_web_proxy">
      <SettingSwitch
        label="I use a proxy"
        value={on}
        onChange={setOn}
        hint="Limit calls and P2P links to relays over TCP or TLS on this browser."
      />
      <SettingNotes>
        <p className="text-sm text-on-surface-variant">
          Set up your proxy in your browser or operating system. Without a compatible relay, calls
          and P2P links will be unavailable.
        </p>
        <p className="text-sm text-on-surface-variant">
          Your browser controls whether WebRTC uses the proxy. In Chrome or Edge, choose “Disable
          non-proxied UDP” for WebRTC. In Firefox, set{' '}
          <code className="wrap-anywhere">media.peerconnection.ice.proxy_only</code> to true.
        </p>
        {on !== saved && (
          <>
            <p role="status" className="text-sm">
              Applying this change reloads all RChat tabs on this site and ends active calls and
              transfers.
            </p>
            {failed && (
              <p role="alert" className="text-sm text-error">
                Allow this site to save settings, then try again.
              </p>
            )}
            <Row gap="sm" wrap>
              <Button onClick={apply}>Apply and reload</Button>
              <Button onClick={() => setOn(saved)}>Cancel</Button>
            </Row>
          </>
        )}
      </SettingNotes>
    </PageRow>
  )
}

export function NetworkSettings() {
  return (
    <PageGroups
      groups={[
        inShell()
          ? { label: 'Device proxy', body: <DeviceProxy /> }
          : { label: 'Browser proxy', body: <BrowserProxy /> },
        { label: 'Your connection', body: <AddressCheck /> },
        {
          label: 'Signed address cards',
          body: (
            <PageRow id="user_address_card">
              <AddressCardCheck />
            </PageRow>
          ),
        },
        {
          label: 'Mesh',
          body: (
            <PageRow id="user_mesh">
              <MeshSettings />
            </PageRow>
          ),
        },
      ]}
    />
  )
}
