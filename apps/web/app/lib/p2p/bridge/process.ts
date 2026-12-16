import { existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { ready as cryptoReady } from '../../crypto/load'
import { loadPermissionRules, setRulesBase } from '../../perms_load'
import { ready as coreReady } from '../core_load'
import { bridgeEnv, linkUrl } from './config'
import type { LinkSocket } from './link'
import { installRuntime } from './runtime'

// The bridge process, beside the server of its instance. It reads its settings from the
// environment, keeps its identity and rooms under BRIDGE_DATA_DIR, and holds one link to the
// server. It listens on no port.

// Opens the link's socket with the headers given.
export type LinkSockets = (url: string, headers: Record<string, string>) => LinkSocket

// The shared rules module: beside the built bridge, or where the web app keeps it in the source
// tree.
const wasmBase = () => {
  const built = new URL('./wasm', import.meta.url)
  return existsSync(fileURLToPath(built))
    ? built.href
    : new URL('../../../../public/wasm', import.meta.url).href
}

// Starts the bridge from `vars` and gives what stops it. Throws, naming the setting, when one is
// missing or malformed.
export const runBridge = async (
  vars: Record<string, string | undefined>,
  sockets: LinkSockets,
  say: (line: string) => void
) => {
  const env = bridgeEnv(vars)
  await installRuntime({ dataDir: env.dataDir })
  setRulesBase(wasmBase())
  await Promise.all([loadPermissionRules(), cryptoReady(), coreReady()])
  const { startBridge } = await import('./bridge')
  const url = linkUrl(env.apiUrl)
  const bridge = await startBridge({
    open: () => sockets(url, { Authorization: `Bearer ${env.secret}` }),
  })
  say(`bridge ${bridge.parts.node.peerId} started`)
  return () => bridge.stop()
}
