import { currentServer } from '../current_server'
import type { Target } from '../actions/types'
import { hostedMembersHidden, p2pMembersHidden } from '../member_list'
import { roomName, serverName, type ServerName } from '../names'
import { railItems, type RailEntry } from '../nav_layout'
import { mutedOf } from '../notify'
import { serverPings, serverUnread as peerUnread } from '../p2p/alerts'
import { roomBanner } from '../p2p/roles'
import { ownsP2pServer } from '../p2p/server/types'
import { loaded as rulesLoaded } from '../perms'
import { scopeMuted, serverPingCount, serverUnread } from '../selectors'
import {
  initialPreview,
  savedPreview,
  type PreviewFacts,
  type SavedPreview,
} from '../server_browser/preview'
import { channelTarget } from '../viewing'
import { listedVoiceCount } from '../voice_rail'
import type { AboutGlyph } from './about'
import { defineHolderFeature, type HostedAccount, type P2pIdentity } from './holder'
import { built, type Live } from './live'
import { HostedServer, P2pRoom } from './place'

type MenuTarget = Extract<Target, { kind: 'server' | 'p2p_server' }>

export interface ServerCard {
  id: string
  name: ServerName
  glyph: AboutGlyph
  facts: PreviewFacts
  preview: SavedPreview | null
  detailed: boolean
  unread: boolean
  pings: number
  muted: boolean
  folder: { id: string; name: string | null } | null
  place: HostedServer | P2pRoom
  target: MenuTarget
  open: (channel?: string) => void
}

interface Page {
  owner: string | null
  cards: ServerCard[]
  more: (() => Promise<void>) | null
}

export type ServerCards = Live<Page>

const empty: Page = { owner: null, cards: [], more: null }

type Position = { at: number; folder: string | null }
const order = <T>(
  servers: T[],
  key: (v: T) => string,
  layout: RailEntry[],
  make: (server: T, position: Position) => Omit<ServerCard, 'folder'>
): ServerCard[] =>
  railItems(servers, key, layout).flatMap((item, at): ServerCard[] => {
    if (item.kind === 'server')
      return [{ ...make(item.server, { at, folder: null }), folder: null }]
    const { id, name } = item.folder
    return item.servers.map(server => ({
      ...make(server, { at, folder: id }),
      folder: { id, name },
    }))
  })

function hosted({ account }: HostedAccount): ServerCards {
  const { store, viewing, conn } = account
  const get = built(
    () => {
      const s = store.getState()
      return [
        s.me,
        s.guest,
        s.servers,
        s.serversMore,
        s.layout.servers,
        s.reads,
        s.pings,
        s.groupPings,
        s.notifyPrefs,
        s.voiceUsers,
        s.channelLabelEpoch,
        s.channelLabelEpochs,
        s.settings.member_lists,
        viewing.useViewing.getState().revision,
        rulesLoaded(),
      ] as const
    },
    ([me, guest, , more, entries]): Page => {
      if (!me || guest) return empty
      const s = store.getState()
      const cards = order(
        me.servers,
        v => v.name,
        entries,
        (summary, position) => {
          const { name: id } = summary
          const detail = currentServer(s, id)
          const channels = new Map<string, { name: string; kind: 'text' | 'forum' | 'voice' }>()
          for (const ch of detail?.channels ?? []) {
            if (viewing.canView(channelTarget(me.username, 'instance', id, ch, conn)))
              channels.set(String(ch.id), { name: ch.name, kind: ch.kind })
          }
          const counts =
            detail &&
            rulesLoaded() &&
            hostedMembersHidden({
              siteOn: s.settings.member_lists !== false,
              siteAdmin: me.is_site_admin,
              member: true,
              detail,
            }) === null
              ? { members: detail.member_count, online: detail.online_count }
              : null
          return {
            id,
            name: serverName(summary, summary.creator === me.username),
            place: HostedServer.open(account, id),
            glyph: { kind: 'hosted', server: id, displayName: summary.display_name },
            target: { kind: 'server', server: id, ...position },
            facts: {
              description: detail ? detail.description : (summary.description ?? null),
              channels,
              counts,
              voice: listedVoiceCount(detail?.channels, s.voiceUsers, ch =>
                channels.has(String(ch.id))
              ),
            },
            preview: savedPreview((detail ?? summary).preview ?? undefined),
            detailed: detail !== undefined,
            unread: serverUnread(s, id),
            pings: serverPingCount(s, id),
            muted: scopeMuted(s, { kind: 'server', name: id }),
            open: channel =>
              void store.getState().openServer(id, channel ? Number(channel) : undefined),
          }
        }
      )
      return { owner: me.username, cards, more: more ? s.loadMoreServers : null }
    }
  )
  return {
    get,
    subscribe(changed) {
      const off = [store.subscribe(changed), viewing.useViewing.subscribe(changed)]
      return () => off.forEach(stop => stop())
    },
  }
}

function peer({ account, app }: P2pIdentity): ServerCards {
  const { store, viewing } = account
  const get = built(
    () => {
      const s = store.getState()
      const p = app.useP2p.getState()
      return [
        p.enabled,
        p.account,
        p.me,
        p.servers,
        p.layout.servers,
        s.me?.username,
        s.guest,
        s.settings.p2p,
        s.settings.member_lists,
        s.notifyPrefs,
        viewing.useViewing.getState().revision,
        rulesLoaded(),
        account.identities.get(app.localId),
      ] as const
    },
    ([enabled, owner, me, servers, entries, username, guest, allowed, lists, prefs]): Page => {
      if (
        !enabled ||
        !owner ||
        !me ||
        owner !== username ||
        guest ||
        !allowed ||
        account.identities.get(app.localId) !== app
      )
        return empty
      const members = Object.values(servers)
        .filter(v => v.me === 'join' && !v.awaitingAcl)
        .sort((a, b) => a.name.localeCompare(b.name))
      const now = account.time.now()
      const cards = order(
        members,
        v => v.id,
        entries,
        (v, position) => {
          const { id } = v
          const channels = new Map<string, { name: string; kind: 'text' | 'forum' | 'voice' }>()
          for (const ch of v.channels) {
            if (ch.gone || (ch.kind !== 'text' && ch.kind !== 'voice')) continue
            if (viewing.canView(app.listedChannelTarget(owner, id, ch)))
              channels.set(ch.id, { name: ch.name, kind: ch.kind })
          }
          const counts =
            rulesLoaded() && p2pMembersHidden(v, me, null, lists !== false) === null
              ? { members: v.joined, online: v.online }
              : null
          return {
            id,
            name: roomName(v.name, ownsP2pServer(v, me)),
            place: P2pRoom.open(app, id),
            glyph: {
              kind: 'room',
              seed: id,
              name: v.name,
              icon: v.about.icon,
              color: roomBanner(v) ?? null,
              pic: v.about.pic,
            },
            target: { kind: 'p2p_server', v, ...position },
            facts: {
              description: v.about.text,
              channels,
              counts,
              voice: listedVoiceCount(v.channels, v.voice, ch => channels.has(ch.id)),
            },
            preview: v.about.preview === undefined ? initialPreview : v.about.preview,
            detailed: !v.about.partial,
            unread: peerUnread(v, prefs, now),
            pings: serverPings(v, prefs),
            muted: mutedOf(prefs, { kind: 'p2ps', room: id }, now),
            open: channel => app.p2pServer.open(id, channel),
          }
        }
      )
      return { owner, cards, more: null }
    }
  )
  return {
    get,
    subscribe(changed) {
      const off = [
        store.subscribe(changed),
        app.useP2p.subscribe(changed),
        viewing.useViewing.subscribe(changed),
        account.identities.subscribe(changed),
      ]
      return () => off.forEach(stop => stop())
    },
  }
}

export const serverCards = defineHolderFeature<ServerCards>('server cards', {
  hostedAccount: hosted,
  p2pIdentity: peer,
})
