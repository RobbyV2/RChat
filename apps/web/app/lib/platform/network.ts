import { randomHex } from '../bytes'
import { invoke, listen, type Invoke } from './desktop'

export type ProxyMode = 'direct' | 'system' | 'pac' | 'chain'
export type ProxyProtocol = 'http' | 'socks5' | 'socks4a' | 'shadowsocks' | 'tor' | 'i2p'
export type ProxyTag = { kind: 'account' | 'identity'; id: string }
export type ProxyRule = { host?: string; tag?: ProxyTag; use: Exclude<ProxyMode, 'pac'> }

export interface ProxyHop {
  kind: ProxyProtocol
  id: string
  host?: string | null
  port?: number | null
  user?: string | null
  tls?: boolean | null
  remoteDns?: boolean | null
  method?: string | null
}

// The data accepted and returned by the shell deliberately has no credentials.
export interface ProxySettings {
  v: 1
  mode: ProxyMode
  chain: ProxyHop[]
  pac: string | null
  rules: ProxyRule[]
  paused: boolean
  previewsThroughProxy: boolean
}

export type Held = 'newer' | 'unreadable' | 'paused' | 'engine' | 'unsupported' | 'restart'

export interface NetworkState {
  settings: ProxySettings | null
  enabled: boolean
  held: Held | null
  systemOnly: boolean
  androidShared?: boolean
}

export type ProxyEvent =
  | { kind: 'held'; why: Held }
  | { kind: 'blocked'; host: string; port: number }
  | {
      kind:
        | 'androidShared'
        | 'ok'
        | 'auth'
        | 'unreachable'
        | 'refused'
        | 'previewsOff'
        | 'changed'
        | 'reroute'
    }

export const network = {
  state: (call: Invoke = invoke) => call<NetworkState>('network_state'),
  pause: (paused: boolean, call: Invoke = invoke) =>
    call<NetworkState>('network_pause', { paused }),
  listen: (onEvent: (event: ProxyEvent) => void) =>
    listen('proxy_state', raw => {
      if (raw && typeof raw === 'object' && 'kind' in raw) onEvent(raw as ProxyEvent)
    }),
  save: (draft: ProxySettings, read: (id: string) => string | undefined, call: Invoke = invoke) => {
    const secrets: Record<string, string> = {}
    const chain = draft.chain.map(hop => {
      const value = read(hop.id)
      if (!value) return hop
      // A replacement never overwrites the saved key before the file is committed.
      const id = randomHex(16)
      secrets[id] = value
      return { ...hop, id }
    })
    return call<NetworkState>('network_save', { settings: { ...draft, chain }, secrets })
  },
}

export const proxyTag = (account: string, local?: string | null): ProxyTag =>
  local ? { kind: 'identity', id: account + '/' + local } : { kind: 'account', id: account }

export const newHop = (kind: 'http' | 'socks5' = 'socks5'): ProxyHop => ({
  id: randomHex(16),
  kind,
  host: '',
  ...(kind === 'http' ? { tls: false, port: 8080 } : { remoteDns: true, port: 1080 }),
})

export const usesChain = (draft: ProxySettings) =>
  draft.mode === 'chain' || draft.rules.some(rule => rule.use === 'chain')

export const settingsError = (draft: ProxySettings) => {
  if (draft.mode === 'pac' && !draft.pac?.trim()) return 'Enter the PAC file address.'
  if (!draft.chain.length && usesChain(draft)) return 'Add a proxy to the chain.'
  for (const hop of draft.chain) {
    if (hop.kind === 'tor' || hop.kind === 'i2p') continue
    if (!hop.host?.trim()) return 'Enter a host for each proxy.'
    if (!Number.isInteger(hop.port) || !hop.port || hop.port < 1 || hop.port > 65535)
      return 'Enter a port from 1 to 65535.'
  }
  if (draft.rules.some(rule => !rule.host?.trim() && !rule.tag?.id))
    return 'Each exception needs a host, account or P2P identity.'
  return null
}
