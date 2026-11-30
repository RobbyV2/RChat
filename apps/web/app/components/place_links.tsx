'use client'

import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useSyncExternalStore,
  type ReactNode,
} from 'react'
import {
  AtSign,
  ChevronRight,
  CircleAlert,
  Hash,
  Lock,
  MessageCircle,
  MessagesSquare,
  Server,
} from 'lucide-react'
import { useAccount, useStore } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { membersOf } from '../lib/forward_locate'
import { placeLookups, requestPlaces, revealsPlace } from '../lib/place_locations'
import { hostedPlaceLabel, peerPlaceLabel, type PlaceLabel } from '../lib/place_link_pill'
import { placeLinkPath, placeShareUrl, type PlaceTarget } from '../lib/message_links'
import type { PlaceLocation } from '../lib/api/gen'
import { PlaceAnchor } from './controls'
import { fullTimeOf } from '../lib/timestamps'
import { notAName, personCalled, serverCalled } from '../lib/names'
import { routeInstanceLink } from '../lib/client/instance_links'
import { openPeerPlace } from '../lib/p2p/place_link'
import { longPress } from './context_menu'
import { openActionMenu } from '../lib/actions/menu'
import { useMask } from '../lib/store'
import { Name, useNameLabels } from './name'
import { Masked } from './ui'
import { PillGlyph } from './forwards'
import { Covered } from './covered'

type Link = { href: string; target: PlaceTarget }
interface Resolved {
  link: Link
  label: PlaceLabel | null | undefined
  location?: PlaceLocation | null
}
const Places = createContext<readonly Resolved[]>([])
const empty: readonly Resolved[] = []
const noPeer = () => 0
const noSubscribe = () => () => {}

export function PlaceLinkScope({
  links,
  fetches,
  children,
}: {
  links: readonly Link[]
  fetches: boolean
  children: ReactNode
}) {
  return links.length ? (
    <ResolvedPlaces links={links} fetches={fetches}>
      {children}
    </ResolvedPlaces>
  ) : (
    <Places.Provider value={empty}>{children}</Places.Provider>
  )
}

function ResolvedPlaces({
  links,
  fetches,
  children,
}: {
  links: readonly Link[]
  fetches: boolean
  children: ReactNode
}) {
  const owner = useAccount()
  const cache = placeLookups(owner)
  const version = useSyncExternalStore(cache.subscribe, cache.version, cache.version)
  const consent = owner.viewing.useViewing(s => s.revision)
  const access = useStore(s =>
    JSON.stringify([s.me?.username, membersOf(s), s.guestServers, s.channelLabelEpoch])
  )
  const hosted = useMemo(
    () =>
      fetches
        ? links.flatMap(({ target }) =>
            target.kind === 'peer' ? [] : [{ target, consent: revealsPlace(owner, target) }]
          )
        : [],
    [fetches, links, owner, consent, access]
  )
  useEffect(() => {
    if (!hosted.length) return
    void cache.load(hosted, access, body => requestPlaces(owner, body))
  }, [owner, cache, hosted, access, version])
  const app = useP2pApp()
  const peer = useMemo(
    () => links.flatMap(({ target }) => (target.kind === 'peer' ? [target] : [])),
    [links]
  )
  const rooms = useP2p(s => (peer.length ? s.rooms : undefined))
  const servers = useP2p(s => (peer.length ? s.servers : undefined))
  const contacts = useP2p(s => (peer.length ? s.contacts : undefined))
  const loading = useP2p(s => peer.length > 0 && s.loading)
  const held = useSyncExternalStore(
    app && peer.length ? app.onHeld : noSubscribe,
    app && peer.length ? app.heldRevision : noPeer,
    noPeer
  )
  useEffect(() => {
    if (!app || loading) return
    for (const target of peer) {
      if (!target.event) continue
      const room = servers?.[target.room]
      const joined = room && !room.awaitingAcl && room.me === 'join'
      if (
        target.ch === null
          ? rooms?.[target.room]
          : joined && room.channels.some(c => c.id === target.ch)
      )
        void app.locateEvent(
          target.event,
          !!target.thread &&
            (!target.ch || app.peerVisible(app.useP2p.getState(), target.room, target.ch))
        )
    }
  }, [app, peer, rooms, servers, loading, consent])
  const resolved = useMemo(
    () =>
      links.map(link => {
        const target = link.target
        if (target.kind === 'peer') {
          const state = rooms && servers && contacts ? { rooms, servers, contacts, loading } : null
          return {
            link,
            label:
              app && state
                ? peerPlaceLabel(
                    state,
                    target,
                    target.event ? app.eventPlace(target.event) : null,
                    !target.ch || app.peerVisible(app.useP2p.getState(), target.room, target.ch)
                  )
                : null,
          }
        }
        if (!fetches) return { link, label: null }
        const location = cache.get(placeLinkPath(target), revealsPlace(owner, target), access)
        return { link, location, label: location && hostedPlaceLabel(target, location) }
      }),
    [
      links,
      fetches,
      cache,
      version,
      access,
      consent,
      owner,
      app,
      held,
      rooms,
      servers,
      contacts,
      loading,
    ]
  )
  return <Places.Provider value={resolved}>{children}</Places.Provider>
}

// The card beneath a message uses its inline link's same gated answer.
export function usePlaceAnswer(target: PlaceTarget) {
  const entries = useContext(Places)
  return entries.find(e => placeLinkPath(e.link.target) === placeLinkPath(target))
}

const kindOf = (target: PlaceTarget) =>
  target.kind === 'peer'
    ? target.thread
      ? 'thread'
      : target.event
        ? 'message'
        : target.ch
          ? 'channel'
          : 'server'
    : target.kind
const icons = {
  message: MessageCircle,
  thread: MessagesSquare,
  channel: Hash,
  server: Server,
  dm: AtSign,
}

export function InlinePlaceLink({ index, fallback }: { index: number; fallback: ReactNode }) {
  const entry = useContext(Places)[index]
  return entry ? <PlaceLink entry={entry} /> : <>{fallback}</>
}

function PlaceLink({ entry }: { entry: Resolved }) {
  const {
    link: { href, target },
    label,
  } = entry
  const owner = useAccount()
  const app = useP2pApp()
  const here = useStore(s => (s.view?.kind === 'channel' ? s.view.server : null))
  const peerRoom = useP2p(s => s.server?.room ?? null)
  const text = useNameLabels()
  const mask = useMask()
  const type = kindOf(target)
  const Icon = icons[type]
  const open = !label
    ? null
    : owner.lifetime.inSession(async () => {
        if (target.kind === 'peer') {
          if (app && owner.identities.viewed() === app)
            await openPeerPlace(app, target, () => owner.identities.viewed() === app)
        } else
          await routeInstanceLink(
            owner,
            { origin: owner.conn.origin, path: placeLinkPath(target) },
            owner
          )
      })
  const server = label?.names?.server
  const channel = label?.names?.channel
  const other = server && server.key !== (server.p2p ? peerRoom : here)
  const sName = server && text(serverCalled(server.name))
  const cName = channel && (text.hiding ? 'Channel' : '#' + mask(channel.name))
  const dm = label?.dm && text(personCalled(label.dm))
  const thread = label?.thread && (text.hiding ? 'Thread' : mask(label.thread))
  const place = dm ? '@' + dm : [cName, sName].filter(Boolean).join(', ')
  const accessible =
    label === undefined
      ? 'Looking up link'
      : label === null
        ? "Link you don't have access to"
        : type === 'message'
          ? 'Message in ' + place
          : type === 'thread'
            ? (thread || 'Thread') + ' in ' + place
            : place
  const title =
    label === null
      ? "You don't have access to this"
      : label?.sent
        ? accessible + ', ' + fullTimeOf(label.sent)
        : accessible
  const copied = target.kind === 'peer' ? placeShareUrl(new URL(href).origin, target) : href
  const context = longPress((x, y) =>
    openActionMenu(
      x,
      y,
      {
        kind: 'link',
        href: copied,
        label: accessible,
        own: true,
        openPlace: open,
      },
      { header: notAName(title) },
      owner
    )
  )
  const blocked = !open
  return (
    <PlaceAnchor
      {...context}
      href={blocked ? undefined : copied}
      role="link"
      tabIndex={0}
      label={accessible}
      aria-disabled={blocked || undefined}
      title={title}
      data-place-link={label === undefined ? 'pending' : label === null ? 'closed' : type}
      onClick={e => {
        e.preventDefault()
        e.stopPropagation()
        if (open) void open()
      }}
      onKeyDown={e => {
        if (e.key === 'Enter' && !e.currentTarget.hasAttribute('href')) {
          e.preventDefault()
          void open?.()
        }
      }}
    >
      {label === undefined ? (
        <Icon size={14} aria-hidden />
      ) : label === null ? (
        <>
          <Lock size={13} aria-hidden />
          No access
        </>
      ) : (
        <>
          {server && (other || !channel) && (
            <>
              <PillGlyph
                server={server}
                own={false}
                picture={label.picture}
                peerPicture={label.peerPicture}
              />
              <Name of={serverCalled(server.name)} look="min-w-0 truncate" />
            </>
          )}
          {channel && (!other || type !== 'message') && (
            <>
              {other && <ChevronRight size={12} aria-hidden />}
              <Hash size={14} aria-hidden />
              <Covered what="channel" look="min-w-0 truncate">
                <Masked text={channel.name} />
              </Covered>
            </>
          )}
          {label.dm && (
            <>
              <AtSign size={14} aria-hidden />
              <Name of={personCalled(label.dm)} look="min-w-0 truncate" />
            </>
          )}
          {(type === 'message' || type === 'thread') && (
            <>
              <ChevronRight size={12} aria-hidden />
              <Icon size={14} aria-hidden />
            </>
          )}
          {type === 'thread' && (
            <Covered what="channel" look="min-w-0 truncate">
              <Masked text={label.thread || 'Thread'} />
            </Covered>
          )}
          {label.sensitive && <CircleAlert size={13} aria-label="Sensitive channel" />}
        </>
      )}
    </PlaceAnchor>
  )
}
