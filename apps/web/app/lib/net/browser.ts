import { loaded } from '../perms'
import { bool } from '../schema'
import { defineSetting, fieldCodec } from '../settings'
import { browserIce } from './routes'
import { inShell } from '../platform/desktop'
import { approved } from '../platform/network_ice'

export const webProxy = defineSetting({
  scope: 'device',
  key: () => 'rchat_proxy_web',
  ...fieldCodec('on', bool, false),
})

export const NO_PROXY_RELAY = 'Calls are off. No TCP or TLS relay is available for proxied calls.'

// A blocked connection must never fall back to the browser's default ICE policy.
export const noCandidates = (): RTCConfiguration => ({
  iceServers: [],
  iceTransportPolicy: 'relay',
})

export const routeIce = (
  config: RTCConfiguration,
  origin?: string,
  proxy = webProxy.read()
): RTCConfiguration | null => {
  if (inShell()) return approved(config) ? config : null
  if (!proxy) return config
  if (!loaded()) return null
  try {
    const at = new URL(origin || window.location.origin)
    const routed = browserIce(at, config.iceServers ?? [], true)
    return routed && { ...config, ...routed }
  } catch {
    return null
  }
}

export const requireIce = (config: RTCConfiguration, origin?: string): RTCConfiguration => {
  const checked = routeIce(config, origin)
  if (!checked) throw new Error(NO_PROXY_RELAY)
  return checked
}
