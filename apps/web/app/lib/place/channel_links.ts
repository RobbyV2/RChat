import { ops } from '../api/gen'
import { operation, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { placeShareUrl } from '../message_links'
import type { P2pApp } from '../p2p/app/runtime'
import { ownsP2pServer } from '../p2p/server/types'
import { built, type Live } from './live'

export interface ChannelOption {
  name: string
  server: string | null
  href: string
  voice: boolean
  sensitive: boolean
  own: boolean
}

export type FindChannels = (text: string, signal: AbortSignal) => Promise<ChannelOption[]>

// A new lookup invalidates the preceding suggestions when a membership or channel changes.
export function hostedChannelLinks(
  account: AccountSession,
  current: string | null
): Live<FindChannels> {
  const { store } = account
  const get = built(
    () => {
      const s = store.getState()
      return [
        s.me?.username,
        s.me?.servers,
        s.guest,
        s.guestServers,
        s.servers,
        s.channelLabelEpoch,
        s.wsStatus,
      ] as const
    },
    ([username, , guest, guestServers]): FindChannels =>
      async (query, signal) => {
        if (!username && !guest) return []
        const rows = await sendTo(
          account,
          operation(ops.suggest_channel_links, {
            body: { query, current, servers: guest ? guestServers : [] },
            signal,
          })
        )
        return rows.map(r => ({
          name: r.name,
          server: r.server === current ? null : r.server_name,
          href: placeShareUrl(account.shareOrigin, {
            kind: 'channel',
            server: r.server,
            channelId: r.channel_id,
          }),
          voice: r.kind === 'voice',
          sensitive: r.sensitive,
          own: r.own,
        }))
      }
  )
  return { get, subscribe: changed => store.subscribe(changed) }
}

export function peerChannelLinks(app: P2pApp, current: string | null): Live<FindChannels> {
  const { useP2p } = app
  const get = built(
    () => {
      const s = useP2p.getState()
      return [s.me, s.servers, s.enabled] as const
    },
    ([me, servers, enabled]): FindChannels =>
      async query => {
        if (!enabled || !me || !app.isCurrent()) return []
        const rooms = Object.values(servers).filter(v => v.me === 'join' && !v.awaitingAcl)
        rooms.sort(
          (a, b) =>
            Number(b.id === current) - Number(a.id === current) ||
            a.name.localeCompare(b.name) ||
            a.id.localeCompare(b.id)
        )
        const needle = query.toLowerCase()
        const options: ChannelOption[] = []
        for (const room of rooms) {
          const byRoom = room.name.toLowerCase().includes(needle)
          for (const ch of room.channels) {
            if (ch.gone || (!byRoom && !ch.name.toLowerCase().includes(needle))) continue
            options.push({
              name: ch.name,
              server: room.id === current ? null : room.name,
              href: placeShareUrl(app.owner.shareOrigin, {
                kind: 'peer',
                room: room.id,
                ch: ch.id,
                event: null,
              }),
              voice: ch.kind === 'voice',
              sensitive: ch.sensitive === true,
              own: ownsP2pServer(room, me),
            })
            if (options.length === 10) return options
          }
        }
        return options
      }
  )
  return { get, subscribe: changed => useP2p.subscribe(changed) }
}
