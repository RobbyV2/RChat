import { P2pProvider, useAccountIdentities } from '../../lib/client/p2p_react'
import { DevicesSection } from './p2p_server_flows'

export function PeerSessionDevices() {
  const identities = useAccountIdentities()
  return identities.map(app => (
    <P2pProvider key={app.localId} identity={app}>
      <DevicesSection sessions />
    </P2pProvider>
  ))
}
