import type { ReactNode } from 'react'
import { openActionMenu } from '../actions/menu'
import { client } from '../client/client'
import type { HomeActor } from '../client/home_actors'
import { switchActor, switcherSession } from '../client/switch_actor'
import { accountLabel, instanceName, nameLabel, type Label } from '../names'
import { isUnsupported } from '../place/feature'
import { featureOf, HostedAccount, P2pIdentity } from '../place/holder'
import { built, type Live } from '../place/live'
import { serverCards, type ServerCard, type ServerCards } from '../place/server_cards'
import { maskOf } from '../profanity'
import type { AboutGlyph } from '../place/about'
import { catalog, type Listing } from './catalog'
import { visibleBlocks } from './preview'
import { preferences, visits, type Mark } from './preferences'

export interface BrowserCard extends Listing {
  title: Label
  glyph: AboutGlyph | null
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
  const current = () =>
    switcherSession(row) === account &&
    account.store.getState().me?.username === username &&
    (!peer || account.identities.get(peer.localId) === peer)

  const get = built(
    () => {
      const s = account.store.getState()
      return [
        source.get(),
        useHome.getState(),
        prefs.get(),
        conceal || s.streamer,
        s.profanityReady,
        account.lifetime.sessionMark(),
        current(),
      ] as const
    },
    ([page, home, saved, streamer, profanityReady, mark, active]): Part => {
      if (!active || page.owner !== username) return empty
      const last = visits(home.owner === username ? home.prefs.recents : [], row.local)
      const pin = new Set(saved.pinned)
      const hide = new Set(saved.hidden)
      const mask = maskOf({ profanityReady })
      const view = { streamer, mask, own: false }
      const label = nameLabel(accountLabel(row.display), view)
      const site = nameLabel(instanceName(actor.instance), view)
      const name = streamer ? (peer ? 'P2P identity' : 'Account') : label + ' · ' + site
      const fresh = () =>
        current() && account.lifetime.sessionMark() === mark && source.get().owner === username
      const more = page.more
        ? {
            key: actor.key,
            name,
            load: async () => {
              if (fresh()) await source.get().more?.()
            },
          }
        : null
      const cards = page.cards.map((card): BrowserCard => {
        const { id, facts, folder } = card
        const lookup = (): ServerCard | undefined =>
          fresh() ? source.get().cards.find(now => now.id === id) : undefined
        const select = (run: (card: ServerCard) => void) => {
          if (!lookup()) return
          void switchActor(row, client.shown(), selected => {
            if (account !== selected) return
            const next = lookup()
            if (next) run(next)
          })
        }
        const own = card.name.own === true
        return {
          key: JSON.stringify([actor.key, id]),
          actor: actor.key,
          source: peer ? 'peer' : 'hosted',
          title: nameLabel(card.name, { ...view, own }),
          account: name,
          folder:
            folder && !streamer
              ? {
                  key: JSON.stringify([actor.key, folder.id]),
                  name: folder.name ? mask(folder.name) : 'Untitled folder',
                }
              : null,
          glyph: streamer ? null : card.glyph,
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
          pinned: pin.has(id),
          hidden: hide.has(id),
          lastVisit: last.get(id) ?? null,
          open: channel =>
            select(now => {
              if (!channel || now.facts.channels.has(channel)) now.open(channel)
            }),
          menu: (x, y, header) => {
            const now = lookup()
            if (now) openActionMenu(x, y, now.target, { header }, account, peer ?? undefined)
          },
          mark: (kind, on) => {
            if (!lookup()) return 'This server is no longer available.'
            const error = prefs.change(id, kind, on)
            if (!error) listeners.forEach(changed => changed())
            return error
          },
        }
      })
      return { cards, more }
    }
  )
  return {
    get,
    subscribe(changed) {
      listeners.add(changed)
      const off = [source.subscribe(changed), useHome.subscribe(changed), client.subscribe(changed)]
      const reload = (event: StorageEvent) => {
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
