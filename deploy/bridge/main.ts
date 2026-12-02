import { runBridge } from '../../apps/web/app/lib/p2p/bridge/process'
import type { LinkSocket } from '../../apps/web/app/lib/p2p/bridge/link'

// `bun main.js`: the bridge process of an instance (BRIDGE_ENABLED).

type Sockets = new (url: string, options: { headers: Record<string, string> }) => LinkSocket

let stop: (() => void) | null = null
const end = () => {
  stop?.()
  process.exit(0)
}
process.on('SIGTERM', end)
process.on('SIGINT', end)
stop = await runBridge(
  process.env,
  (url, headers) => new (WebSocket as unknown as Sockets)(url, { headers }),
  line => console.log(line)
)
