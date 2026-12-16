import type { RChatState } from './store_types'

type Servers = Pick<RChatState, 'servers'> &
  Partial<Pick<RChatState, 'channelLabelEpoch' | 'channelLabelEpochs'>>

// A list of channels whose viewing labels are still current on this connection.
export const currentServer = (s: Servers, server: string) => {
  const epoch = s.channelLabelEpoch ?? 0
  if ((s.channelLabelEpochs?.[server] ?? 0) !== epoch) return undefined
  return Object.hasOwn(s.servers, server) ? s.servers[server] : undefined
}
