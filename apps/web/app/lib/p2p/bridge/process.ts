import { loadPermissionRules } from '../../perms_load'
import { bridgeEnv, linkUrl } from './config'
import type { LinkSocket } from './link'
import { BRIDGE_HEADER, BRIDGE_PROTOCOL } from './protobuf'
import { installRuntime } from './runtime'

// The bridge process, beside the server of its instance. It reads its settings from the
// environment, keeps its identity and rooms under BRIDGE_DATA_DIR, and holds one link to the
// server. It listens on no port.

// Opens the link's socket with the headers given.
export type LinkSockets = (url: string, headers: Record<string, string>) => LinkSocket

// Starts the bridge from `vars` and gives what stops it. Throws, naming the setting, when one is
// missing or malformed.
export const runBridge = async (
  vars: Record<string, string | undefined>,
  sockets: LinkSockets,
  say: (line: string) => void
) => {
  const env = bridgeEnv(vars)
  await installRuntime({ dataDir: env.dataDir })
  await loadPermissionRules()
  const { startBridge } = await import('./bridge')
  const url = linkUrl(env.apiUrl)
  const bridge = await startBridge({
    open: () =>
      sockets(url, { Authorization: `Bearer ${env.secret}`, [BRIDGE_HEADER]: BRIDGE_PROTOCOL }),
  })
  say(`bridge ${bridge.parts.node.peerId} started`)
  return () => bridge.stop()
}
