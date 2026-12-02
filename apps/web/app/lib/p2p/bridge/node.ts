import { P2pStore } from '../db'
import { Dms } from '../dm'
import { localDefaults } from '../limits'
import { P2pNode, type Transport } from '../node'
import { Servers } from '../server'
import { runtimeLimits } from '../user_limits'
import { realClock, type Clock } from '../session'

// The bridge's P2P member device: a node with its direct messages and servers on a store, with
// nothing of the app around it. It never fetches a file or a link on its own, and shows, filters
// and notifies nothing.

export const BRIDGE_NAME = 'Widget bridge'
export const BRIDGE_DB = 'rchat-p2p:bridge'

export interface BridgeNode {
  node: P2pNode
  store: P2pStore
  servers: Servers
  stop: () => void
}

export const startNode = async (o: {
  transport: Transport
  clock?: Clock
  db?: string
  frameLinks?: (room: string) => import('../room_frames').FrameLink[] | null
}): Promise<BridgeNode> => {
  const clock = o.clock ?? realClock
  const rt = runtimeLimits(localDefaults())
  const store = await P2pStore.create(o.db ?? BRIDGE_DB)
  const node = await P2pNode.open(
    { ...rt.node, store, transport: o.transport, host: 'bridge', clock, label: 'Bridge' },
    { name: BRIDGE_NAME }
  )
  if (!node) throw new Error('the bridge has no identity')
  const dms = new Dms({ ...rt.dms, node, store, clock })
  const servers = new Servers({
    ...rt.servers,
    node,
    store,
    dms,
    clock,
    autoMax: () => 0,
    attachments: () => false,
    letIn: () => 'off',
    frameLinks: o.frameLinks,
  })
  await dms.start()
  await servers.start()
  await node.start()
  return {
    node,
    store,
    servers,
    stop: () => {
      servers.stop()
      dms.stop()
      node.stop()
      store.close()
    },
  }
}
