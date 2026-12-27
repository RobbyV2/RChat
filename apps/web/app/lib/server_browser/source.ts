import type { ReactNode } from 'react'
import { openActionMenu } from '../actions/menu'
import { ctxFor } from '../actions/ctx'
import { runAction } from '../actions/registry'
import { client } from '../client/client'
import type { HomeActor } from '../client/home_actors'
import {
  accountLabel,
  instanceAddress,
  instanceName,
  nameLabel,
  serverCalled,
  type Label,
} from '../names'
import { counts } from '../remote/unread'
import { isUnsupported } from '../place/feature'
import { featureOf, HostedAccount, P2pIdentity } from '../place/holder'
import { built, type Live } from '../place/live'
import { serverCards, type ServerCard, type ServerCards } from '../place/server_cards'
import { maskOf } from '../profanity'
import type { AboutGlyph } from '../place/about'
import { browserAccess } from './accounts'
import { connected } from './offline'
import { organizer, type Organizer } from './organize'
import { remoteFeed, type RemoteFeed } from './remote'
import { catalog, type Listing } from './catalog'
import { visibleBlocks } from './preview'
import { preferences, visits, type Mark } from './preferences'

export interface BrowserCard extends Listing {
  title: Label
  glyph: AboutGlyph | null
  banner: string | null
  loadDetails?: () => Promise<void>
  editPreview?: () => void
  openApp?: (appId: number) => void
  organize?: () => Organizer | undefined
  quick?: (action: 'read' | 'mute') => void
  move(anchor: string, after: boolean): string | null
  open(channel?: string): void
  menu(x: number, y: number, header: ReactNode): void
  mark(kind: Mark, on: boolean): string | null
}

export interface MoreServers {
  key: string
  name: string
  load(): Promise<void>
}

interface Part {
  cards: BrowserCard[]
  more: MoreServers | null
  remote?: RemoteFeed
}
const empty: Part = { cards: [], more: null }

function actorSource(
  actor: HomeActor,
  source: ServerCards,
  username: string,
  conceal: boolean
): Live<Part> {
  const { account, peer, row } = actor
  const prefs = preferences(account.conn, username, row.local)
  const { useHome } = account.home
  const listeners = new Set<() => void>()
  const access = browserAccess(actor)
  const remote = peer ? undefined : remoteFeed(actor, access.current)

  const get = built(
    () => {
      const s = account.store.getState()
      return [
        access.current() ? source.get() : null,
        useHome.getState(),
        prefs.get(),
        conceal || s.streamer || client.device.streamer,
        s.profanityReady,
        account.lifetime.sessionMark(),
        s.token,
        remote?.active() ? remote.rows.get() : null,
      ] as const
    },
    ([page, home, saved, streamer, profanityReady, mark, token, memberships]): Part => {
      if (!page || page.owner !== username) return empty
      const last = visits(home.owner === username ? home.prefs.recents : [], row.local)
      const pin = new Set(saved.pinned)
      const hide = new Set(saved.hidden)
      const rank = new Map(saved.order?.map((id, index) => [id, index]))
      const mask = maskOf({ profanityReady })
      const view = { streamer, mask, own: false }
      const label = nameLabel(accountLabel(row.display), view)
      const site = nameLabel(instanceName(actor.instance), view)
      const host = nameLabel(instanceAddress(account.conn.host), view)
      const instance = site === host ? site : site + ' (' + host + ')'
      const owner = peer || label !== username ? ' @' + username : ''
      const name = streamer ? (peer ? 'P2P identity' : 'Account') : label + owner + ' · ' + instance
      // Resetting a P2P identity can reuse the app and local slot.
      const fresh = () => {
        const state = account.store.getState()
        if (
          !access.current() ||
          mark.aborted ||
          state.token !== token ||
          (!streamer && (state.streamer || client.device.streamer))
        )
          return false
        const now = source.get()
        return now.owner === username && now.peerKey === page.peerKey
      }
      const more = page.more
        ? {
            key: actor.key,
            name,
            load: async () => {
              if (connected() && fresh()) await source.get().more?.()
            },
          }
        : null
      const keyOf = (id: string) => JSON.stringify([actor.key, id])
      const local = (id: string, available: () => boolean) => ({
        key: keyOf(id),
        actor: actor.key,
        rank: rank.get(id),
        pinned: pin.has(id),
        hidden: hide.has(id),
        mark: (kind: Mark, on: boolean) => {
          if (!available()) return 'This server is no longer available.'
          const error = prefs.change(id, kind, on)
          if (!error) listeners.forEach(changed => changed())
          return error
        },
        move: (target: string, after: boolean) => {
          if (!available()) return 'This server is no longer available.'
          const ids = source.get().cards.map(c => c.id)
          if (remote?.active()) ids.push(...remote.rows.get().keys())
          const anchor = ids.find(k => keyOf(k) === target)
          const now = prefs.get()
          if (
            !anchor ||
            now.pinned.includes(id) !== now.pinned.includes(anchor) ||
            now.hidden.includes(id) !== now.hidden.includes(anchor)
          )
            return 'That position is no longer available.'
          const error = prefs.move(id, anchor, after, ids)
          if (!error) listeners.forEach(changed => changed())
          return error
        },
      })
      const cards = page.cards.map((card): BrowserCard => {
        const { id, facts, folder } = card
        const lookup = (): ServerCard | undefined =>
          fresh() ? source.get().cards.find(now => now.id === id) : undefined
        const select = (can: (card: ServerCard) => boolean) => {
          const ready = () => {
            const now = lookup()
            return now && can(now) ? now : undefined
          }
          return access.select(() => !!ready()) ? ready() : undefined
        }
        const own = card.name.own === true
        let activity: number | null | undefined
        return {
          ...local(id, () => !!lookup()),
          source: peer ? 'peer' : 'hosted',
          instance: streamer ? undefined : host,
          alias: streamer || peer ? undefined : mask(id),
          joinedAt: streamer ? null : card.joinedAt,
          get activity() {
            if (streamer) return null
            if (activity === undefined) activity = card.activity()
            return activity
          },
          organize:
            !streamer && (folder || page.cards.length > 1)
              ? () =>
                  organizer(
                    actor,
                    id,
                    () => {
                      if (!fresh()) return []
                      const hidden = new Set(prefs.get().hidden)
                      return source.get().cards.filter(c => hidden.has(c.id) === hide.has(id))
                    },
                    view
                  )
              : undefined,
          quick: action => {
            const now = lookup()
            if (!now) return
            const ctx = ctxFor(account.store.getState(), now.target, 'menu', account, peer)
            if (action === 'read') {
              if (now.unread || now.pings) void runAction('mark_server_read', ctx)
            } else if (card.muted === now.muted) {
              void runAction(now.muted ? 'unmute_server' : 'mute_server', ctx, { value: 'forever' })
            }
          },
          title: nameLabel(card.name, { ...view, own }),
          openApp:
            !peer &&
            !streamer &&
            card.preview?.layout.blocks.some(b => b.kind === 'app') &&
            facts.apps
              ? appId => {
                  const chosen = (now: ServerCard) =>
                    !!now.facts.apps &&
                    !!now.preview?.layout.blocks.some(b => b.kind === 'app' && b.app === appId)
                  if (!connected() || !select(chosen)) return
                  const intent = client.actorSelectionMark()
                  void account.store
                    .getState()
                    .openServer(id)
                    .then(() => {
                      const state = account.store.getState()
                      const now = lookup()
                      if (
                        intent === client.actorSelectionMark() &&
                        client.canWritePage(account) &&
                        now &&
                        chosen(now) &&
                        !state.activeDialog &&
                        state.view?.kind === 'channel' &&
                        state.view.server === id
                      )
                        state.openDialog({
                          kind: 'app_preview',
                          server: id,
                          workspace: true,
                          appId,
                        })
                    })
                }
              : undefined,
          account: name,
          folder:
            folder && !streamer
              ? {
                  key: JSON.stringify([actor.key, folder.id]),
                  name: folder.name ? mask(folder.name) : 'Untitled folder',
                }
              : null,
          glyph: streamer ? null : card.glyph,
          banner: streamer ? null : card.banner,
          editPreview:
            !streamer && card.manage && card.detailed && card.preview
              ? () => {
                  if (!select(now => now.manage && now.detailed && !!now.preview)) return
                  if (peer)
                    peer.p2p.openDialog({ kind: 'server_settings', room: id, tab: 'preview' })
                  else
                    account.store
                      .getState()
                      .openDialog({ kind: 'server_settings', server: id, section: 'preview' })
                }
              : undefined,
          loadDetails:
            peer || streamer || card.detailed
              ? undefined
              : async () => {
                  const now = lookup()
                  const state = account.store.getState()
                  if (
                    now &&
                    connected() &&
                    !now.detailed &&
                    !state.streamer &&
                    !state.authExpired &&
                    prefs.get().hidden.includes(id) === hide.has(id)
                  )
                    await state.discoverChannels(id)
                },
          blocks:
            !streamer && card.preview
              ? visibleBlocks(
                  card.preview.layout,
                  facts,
                  'members',
                  maskOf({ profanityReady }, own)
                )
              : [],
          channels: streamer ? [] : Array.from(facts.channels.values(), ch => mask(ch.name)),
          unread: card.unread,
          pings: card.pings,
          muted: card.muted,
          voice: streamer ? 0 : facts.voice,
          lastVisit: last.get(id) ?? null,
          open: channel => {
            select(now => !channel || now.facts.channels.has(channel))?.open(channel)
          },
          menu: (x, y, header) => {
            const now = lookup()
            if (now) openActionMenu(x, y, now.target, { header }, account, peer ?? undefined)
          },
        }
      })
      if (remote && memberships)
        for (const [id, row] of memberships) {
          const valid = () => fresh() && remote.active() && remote.rows.get().get(id) === row
          const { unread, mentions } = counts(row)
          const open = () => {
            if (access.select(valid) && valid())
              account.store.getState().openDialog({
                kind: 'remote_servers',
                place: { host: row.host, server: row.server },
              })
          }
          cards.push({
            ...local(id, valid),
            source: 'remote',
            title: nameLabel(serverCalled(row.server), view),
            account: name,
            instance: streamer ? undefined : row.host,
            folder: null,
            glyph: null,
            banner: null,
            blocks: [],
            channels: [],
            voice: 0,
            unread: unread > 0,
            pings: mentions,
            muted: false,
            lastVisit: null,
            joinedAt: streamer ? null : row.joined_at,
            open,
            menu: open,
          })
        }
      return { cards, more, remote: memberships ? remote : undefined }
    }
  )
  return {
    get,
    subscribe(changed) {
      listeners.add(changed)
      const off = [
        source.subscribe(changed),
        useHome.subscribe(changed),
        client.subscribe(changed),
        client.book.subscribe(changed),
        ...(remote ? [remote.rows.subscribe(changed)] : []),
      ]
      const reload = (event: StorageEvent) => {
        if (event.key?.startsWith('rchat_token:')) return changed()
        if (event.key !== null && event.key !== prefs.key) return
        prefs.reload()
        changed()
      }
      window.addEventListener('storage', reload)
      return () => {
        listeners.delete(changed)
        off.forEach(stop => stop())
        window.removeEventListener('storage', reload)
      }
    },
  }
}

export function browserSource(actors: readonly HomeActor[], conceal: boolean) {
  const parts = actors.flatMap(actor => {
    if (!actor.row.username) return []
    const holder = actor.peer ? P2pIdentity.of(actor.peer) : HostedAccount.of(actor.account)
    const source = featureOf(serverCards, holder)
    return isUnsupported(source) ? [] : [actorSource(actor, source, actor.row.username, conceal)]
  })
  const get = built(
    () => parts.map(part => part.get()),
    views => {
      const cards = views.flatMap(view => view.cards)
      return {
        search: catalog(cards),
        count: cards.length,
        hidden: cards.filter(card => card.hidden).length,
        more: views.flatMap(view => (view.more ? [view.more] : [])),
        feeds: views.flatMap(view => (view.remote ? [view.remote] : [])),
      }
    }
  )
  return {
    get,
    subscribe(changed: () => void) {
      const off = parts.map(part => part.subscribe(changed))
      return () => off.forEach(stop => stop())
    },
  }
}
