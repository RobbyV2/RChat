// A preview can say that a name still needs DNS. Only the native connector can
// grant a connection, after checking the live settings and every address.
import { sharedRules, type PermsModule } from '../perms'
import { arr, bool, int, lit, obj, parseJson, union } from '../schema'

type Owner = { kind: 'account' | 'identity'; id: string }
type Source =
  | { entry: 'webview' | 'preview' | 'federation' }
  | { entry: 'account'; tag: Owner }
  | { entry: 'engine'; engine: 'tor' | 'i2p' }
  | { entry: 'configured'; service: string }

export type RouteQuery = Source & { host: string; port: number; ownPorts?: number[] }

const preview = obj({
  status: union(lit('allowed'), lit('lookup'), lit('held'), lit('refused')),
  path: union(
    lit('direct'),
    lit('system'),
    lit('pac'),
    lit('chain'),
    lit('newer'),
    lit('unreadable'),
    lit('paused'),
    lit('engine'),
    lit('restart'),
    lit('unsupported')
  ),
  proxy: bool,
})

const ice = obj({ relayOnly: bool, indices: arr(int({ min: 0, max: 31 }), { max: 32 }) })
type Rules = Pick<PermsModule, 'route_preview' | 'route_browser_ice'>

// Only a missing file selects the defaults. An unreadable file must hold connections.
export const previewRoute = (
  query: RouteQuery,
  settings: string | null,
  rules: Rules = sharedRules()
) => {
  const raw = rules.route_preview(JSON.stringify(query), settings ?? undefined)
  if (!raw) return null
  const read = parseJson(raw, preview)
  return read.ok ? read.value : null
}

// A missing result means calls are unavailable. Keep each credential attached
// to its original URL even when TLS relays move to the front.
export const browserIce = (
  instance: URL,
  servers: readonly RTCIceServer[],
  proxyOn: boolean,
  rules: Rules = sharedRules()
): RTCConfiguration | null => {
  if (instance.protocol !== 'https:' && instance.protocol !== 'http:') return null
  const port = instance.port ? Number(instance.port) : instance.protocol === 'https:' ? 443 : 80
  const choices = servers.flatMap(server =>
    [server.urls].flat().map(url => ({ ...server, urls: url }))
  )
  const raw = rules.route_browser_ice(
    instance.hostname,
    port,
    JSON.stringify(choices.map(s => s.urls)),
    proxyOn
  )
  if (!raw) return null
  const read = parseJson(raw, ice)
  if (!read.ok) return null
  const { relayOnly, indices } = read.value
  if (
    (proxyOn && !relayOnly) ||
    (relayOnly && !indices.length) ||
    indices.some(i => i >= choices.length)
  )
    return null
  return {
    iceServers: indices.map(i => choices[i]),
    ...(relayOnly ? { iceTransportPolicy: 'relay' } : {}),
  }
}
