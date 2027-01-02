'use client'
import { dmOpenBlock, p2pBlock } from '../lib/policy'
import { FxLayer } from './fx/fx_layer'
import { UpcomingEvents } from './room/room_event_card'
import { HomeGreeting } from './fx/fun_moments'
import { useProfileOpener } from './profile_card'
import { NewsPage } from './profile_posts/news'
import { LettersPage } from './letters/letters_page'
import { feedAvailable } from '../lib/feed_navigation'
import { canOpenLetters, openLetters } from '../lib/letters/navigation'
import { Covered } from './covered'
import { Name, NameSelect, useNameLabel, useNameLabels } from './name'
import {
  handleName,
  instanceAddress,
  instanceName,
  labelWith,
  p2pName,
  personCalled,
  serverCalled,
  type NameValue,
  type Label,
} from '../lib/names'
import { identityPerson } from '../lib/people'
import { TourCard } from './onboarding/tour_card'
import { openPeerLink } from '../lib/client/peer_links'
import { ViewActorTag } from './view_actor'
import { P2pProvider, useP2pApp, useP2p } from '../lib/client/p2p_react'
import type { P2pApp } from '../lib/p2p/app/runtime'

import { AccountProvider, useAccount } from '../lib/client/react'

import { useMemo, useState, useId, useSyncExternalStore, type ReactNode } from 'react'
import { logoutForLogin } from '../login/account_login'
import { useRouter } from 'next/navigation'
import {
  Bell,
  CheckCheck,
  Command,
  Compass,
  Hash,
  House,
  LayoutGrid,
  Lightbulb,
  LogIn,
  CircleUserRound,
  Ellipsis,
  MailPlus,
  Menu,
  MessageCircle,
  Newspaper,
  Pin,
  Plus,
  QrCode,
  UserPlus,
  Users,
  Volume2,
  Waypoints,
  X,
} from 'lucide-react'
import { allPings, useStore } from '../lib/store'
import {
  INBOX_SHOWN,
  PINNED_SHOWN,
  RECENTS_SHOWN,
  greeting,
  isNewAccount,
  recentKey,
  recentShown,
  type Recent,
} from '../lib/home'
import { useHome, useHomeTips } from '../lib/home_store'
import { usePalette } from '../lib/palette'
import { usePaletteKey } from './palette'
import { openActionMenu } from '../lib/actions/menu'
import type { Target } from '../lib/actions/types'
import { pinnedConversations, type PinnedConversation } from '../lib/place/pinned_conversations'
import { conversation, type Conversation } from '../lib/place/conversation'
import { passwordSignup } from '../lib/features'
import { accountBenefits, guestHomeLine } from '../lib/guest_chat'
import { enterKey } from '../lib/keys'
import { longPress } from './context_menu'
import { dragScope, useDrag } from './drag'
import { InboxButton, InboxPreview, useInboxCount } from './inbox'
import { PaletteButton } from './palette'
import { FriendsSection } from './friends'
import { PingBadge, pingLabel } from './ping_badge'
import { RowTyping } from './typing_indicator'
import { ServerGlyph } from './server_rail'
import { ServerBrowser } from './server_browser'
import StatusClock from './status_clock'
import { UserAvatar } from './user_avatar'
import {
  Button,
  IconButton,
  ListRow,
  Chip,
  LinkButton,
  CardButton,
  MediaButton,
  TextField,
} from './controls'
import { Masked } from './ui'
import { RowsSkeleton } from './skeletons'
import { Row, Stack, Surface, Inset, Grid, ActionGrid } from './layout'
import { type P2pState } from '../lib/p2p/app'
import type { P2pDialog } from '../lib/p2p/app/store'
import { cardRows, homeCard, onlineText, p2pEntry, type CardState } from '../lib/p2p/home_card'
import { displayName } from '../lib/p2p/contacts'
import { placesOf } from '../lib/p2p/palette_source'
import { ServerIcon } from './server_about'
import { P2pServerGlyph } from './p2p/p2p_server_glyph'
import { KeyAvatar, P2pBadge, PresenceDot } from './p2p/p2p_badge'
import { ElsewhereNotice } from './p2p/p2p_home'
import { LabelText, useInstanceLabel } from './instance_badge'

import { client } from '../lib/client/client'
import { ActorScope, useHomeActors } from './home_actors'
import { switchActor } from '../lib/client/switch_actor'
import { routeName } from '../lib/client/route_name'
import type { HomeActor } from '../lib/client/home_actors'
import type { AccountSession } from '../lib/client/session'
import { useAddingAllowed } from './add_instance'
import { AccountTag, ActorAvatar } from './account_tag'
import { holder } from '../lib/stable_key'
import { time } from '../lib/platform/time'
import { webRtcHost } from '../lib/platform/desktop'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { featureOf, HostedAccount, P2pIdentity, type Holder } from '../lib/place/holder'
import { constant, type Live } from '../lib/place/live'
import { HostedDm, HostedServer, P2pDm, P2pRoom, isHosted, type Place } from '../lib/place/place'
import { placeRow, type PlaceRow, type RowFace, type SeenNames } from '../lib/place/place_row'
import { useLive } from '../lib/place/react'
import { unreadPlaces, type UnreadPlacesState } from '../lib/place/unread_places'

function showOwner(account: AccountSession, peer?: P2pApp | null) {
  if (client.shown() !== account) client.show(account)
  if (peer && account.identities.viewed() !== peer) account.identities.show(peer)
}

// Only inset the sides. The card supplies the space between lines.
function Line({ children }: { children: ReactNode }) {
  return (
    <Inset pad="sm" inset="sides">
      {children}
    </Inset>
  )
}

// A card's controls under its text, inset like its heading.
function Controls({ children }: { children: ReactNode }) {
  return (
    <Inset pad="sm" inset="sides" align="start" place="mt-auto">
      {children}
    </Inset>
  )
}

function Card({
  title,
  icon,
  action,
  children,
  className = '',
}: {
  title: string
  icon: ReactNode
  action?: ReactNode
  children: ReactNode
  className?: string
}) {
  const id = `home-${title.toLowerCase().replace(/[^a-z]+/g, '-')}`
  return (
    <section
      aria-labelledby={id}
      className={`min-w-0 rounded-2xl bg-surface-container-low ${className}`}
    >
      <Inset pad="sm" gap="sm" place="h-full">
        <Inset pad="sm" inset="chip">
          <Row gap="xs" wrap>
            <Row as="h2" id={id} gap="xs" look="font-medium text-on-surface">
              <span className="shrink-0 text-on-surface-variant">{icon}</span>
              <span className="min-w-0 wrap-anywhere">{title}</span>
            </Row>
            {action && (
              <Row as="span" gap="none" place="ml-auto max-w-full" wrap>
                {action}
              </Row>
            )}
          </Row>
        </Inset>
        {children}
      </Inset>
    </section>
  )
}

function Empty({ children }: { children: ReactNode }) {
  return (
    <Line>
      <p className="text-sm text-on-surface-variant">{children}</p>
    </Line>
  )
}

// A pinned DM's end: typing dots before its ping count, else its unread mark.
function DmEnd({
  peer,
  typers,
  unread,
  pings,
}: {
  peer: boolean
  typers: readonly string[]
  unread: boolean
  pings: number
}) {
  if (!typers.length) return <UnreadMark unread={unread} pings={pings} />
  return (
    <Row as="span" gap="xs" place="ml-auto shrink-0">
      <RowTyping names={typers} p2p={peer} />
      <PingBadge count={pings} />
    </Row>
  )
}

function UnreadMark({ unread, pings }: { unread: boolean; pings: number }) {
  if (pings > 0) return <PingBadge count={pings} className="ml-auto" />
  if (!unread) return null
  return (
    <span
      title="Unread"
      aria-label="Unread"
      role="img"
      className="ml-auto size-2 shrink-0 rounded-full bg-error"
    />
  )
}

function Greeting({
  total,
  accounts = 1,
  unread = false,
}: { total?: number; accounts?: number; unread?: boolean } = {}) {
  const me = useStore(s => s.me)
  const streamer = useStore(s => s.streamer)
  const pings = useInboxCount()
  const [hour] = useState(() => new Date(time().now()).getHours())
  return (
    <FxLayer area="home" place={null} empty={false}>
      <Surface tone="plain" radius="none" pad="none" gap="2xs">
        <h1 className="text-xl font-semibold wrap-anywhere text-on-surface sm:text-2xl">
          {streamer || !me ? (
            'Welcome back'
          ) : (
            <>
              {greeting(hour)}, <Name of={personCalled(me.display_name, null, true)} />
            </>
          )}
        </h1>
        <HomeGreeting />
        <p className="text-sm text-on-surface-variant">
          {accounts > 1
            ? `You have ${pingLabel(total ?? pings)} across ${accounts} accounts.`
            : (total ?? pings) > 0
              ? `You have ${pingLabel(total ?? pings)}.`
              : unread
                ? 'You have unread messages.'
                : "You're all caught up."}
        </p>
      </Surface>
    </FxLayer>
  )
}

function Tips() {
  const acct = useAccount()
  const tips = useHomeTips()
  if (!tips.length) return null
  return (
    <Surface as="aside" aria-label="Home tips" tone="low" radius="lg" pad="sm" gap="xs">
      <Row gap="sm">
        <Lightbulb size={16} aria-hidden className="shrink-0 text-primary" />
        <details className="min-w-0 flex-1 text-sm text-on-surface-variant">
          <summary className="cursor-pointer font-medium text-on-surface">Chat shortcuts</summary>
          <Inset pad="sm" gap="xs">
            {tips.map(t => (
              <p key={t.id} data-tip={t.id}>
                {t.text}
              </p>
            ))}
          </Inset>
        </details>
        <IconButton icon={X} label="Dismiss tips" size="sm" onClick={() => acct.home.hideTips()} />
      </Row>
    </Surface>
  )
}

const useP2pCard = () => {
  const enabled = useP2p(s => s.enabled)
  const loading = useP2p(s => s.loading)
  const status = useP2p(s => s.status)
  const paused = useP2p(s => s.paused)
  const elsewhere = useP2p(s => s.elsewhere)
  const contacts = useP2p(s => s.contacts)
  const presence = useP2p(s => s.presence)
  const serverInvites = useP2p(s => s.serverInvites.length)
  const coOwnerAsks = useP2p(s => s.coOwnerAsks.length)
  const transferAsks = useP2p(s => s.transferAsks.length)
  const error = useP2p(s => s.error)
  const { label } = useInstanceLabel()
  return useMemo(
    () =>
      homeCard(
        {
          enabled,
          loading,
          status,
          paused,
          elsewhere,
          contacts,
          presence,
          serverInvites,
          coOwnerAsks,
          transferAsks,
          label,
          error,
        },
        webRtcHost()
      ),
    [
      enabled,
      loading,
      status,
      paused,
      elsewhere,
      contacts,
      presence,
      serverInvites,
      coOwnerAsks,
      transferAsks,
      label,
      error,
    ]
  )
}

const p2pAct = (identity: P2pApp) => (state: CardState, dialog: P2pDialog) => {
  const { p2p } = identity

  const entry = p2pEntry(state)
  if (entry === 'home') p2p.openHome()
  else p2p.openDialog(entry === 'enable' ? { kind: 'enable' } : dialog)
}

function QuickActions({
  as,
  accounts,
  actor,
  fresh = false,
}: { fresh?: boolean; as?: ReactNode; accounts?: HomeActor[]; actor?: P2pApp | null } = {}) {
  const identity = useP2pApp()

  const acct = useAccount()
  const openProfile = useProfileOpener()
  const me = useStore(s => s.me)
  const letters = useStore(canOpenLetters)
  const feed = useStore(feedAvailable)
  const [more, showMore] = useState(false)
  const extra = useId()
  const openDialog = useStore(s => s.openDialog)
  const goHome = useStore(s => s.goHome)
  const canAdd = useAddingAllowed()
  const palette = usePalette(s => s.open)
  const paletteKey = usePaletteKey()
  const p2pOn = useStore(s => s.settings.p2p)
  const p2pBlocked = useStore(p2pBlock)
  const p2pState = useP2pCard().state
  const [asking, setAsking] = useState(false)
  const [name, setName] = useState('')
  const [problem, setProblem] = useState<{ error: string; host?: string } | null>(null)
  const openCode = (kind: 'invite' | 'contact') => {
    const anyEnabled = [acct, ...client.live()].some(account =>
      account.identities.list().some(app => app.useP2p.getState().enabled)
    )
    if (anyEnabled) openPeerLink(acct, { kind }, actor ?? null, client.shown())
    else if (identity) {
      showOwner(acct, identity)
      p2pAct(identity)(
        p2pState,
        kind === 'invite' ? { kind: 'server_new', tab: 'join' } : { kind: 'add' }
      )
    }
  }
  const submit = () => {
    const target = name.trim().replace(/^@/, '')
    if (!target) return
    const candidates = accounts ? accounts.filter(a => a.row.username).map(a => a.account) : [acct]
    const routed = routeName(
      target,
      acct,
      candidates.map(account => ({
        account,
        host: account.conn.host,
        lastShown: client.accounts.lastShown(account),
      }))
    )
    if (!routed.account) {
      setProblem(routed)
      return
    }
    const line = dmOpenBlock(routed.account.store.getState(), routed.name)
    if (line) {
      setProblem({ error: line })
      return
    }
    setProblem(null)
    setAsking(false)
    setName('')
    showOwner(routed.account)
    void routed.account.store.getState().startDm(routed.name)
  }
  return (
    <Stack as="section" gap="xs" aria-label="Quick actions">
      {as}
      <Stack gap="none" place="max-w-xl w-full">
        <ActionGrid label="Start or open">
          <Button
            variant="tonal"
            icon={MessageCircle}
            label="Message someone"
            aria-expanded={asking}
            onClick={() => {
              showMore(false)
              setAsking(a => !a)
            }}
          >
            Message
          </Button>
          {letters && (
            <Button
              variant="tonal"
              icon={MailPlus}
              onClick={() => {
                showOwner(acct)
                openLetters(acct, true)
              }}
            >
              New letter
            </Button>
          )}
          {me && (
            <Button
              variant="tonal"
              icon={CircleUserRound}
              title="My profile and posts"
              onClick={e => {
                showOwner(acct)
                openProfile(e, me, null)
              }}
            >
              Profile
            </Button>
          )}
          <Button
            variant="tonal"
            icon={Ellipsis}
            label="More actions"
            aria-controls={extra}
            aria-expanded={more}
            onClick={() => {
              setAsking(false)
              showMore(value => !value)
            }}
          >
            More
          </Button>
        </ActionGrid>
      </Stack>
      <div id={extra} hidden={!more}>
        <Grid cols={{ base: 1, sm: 2, lg: 3 }} gap="xs">
          <CardButton
            onClick={() => {
              showOwner(acct)
              goHome('servers')
            }}
            tone="low"
            pad="sm"
          >
            <LayoutGrid size={18} className="shrink-0 text-primary" />
            <span className="min-w-0 leading-tight">Browse servers</span>
          </CardButton>
          {feed && (
            <CardButton
              onClick={() => {
                showOwner(acct)
                goHome('feed')
              }}
              tone="low"
              pad="sm"
            >
              <Newspaper size={18} className="shrink-0 text-primary" />
              <span className="min-w-0 leading-tight">News feed</span>
            </CardButton>
          )}
          {!fresh && (
            <>
              <CardButton
                onClick={() => {
                  showOwner(acct)
                  openDialog({ kind: 'add_server', tab: 'create' })
                }}
                tone="low"
                pad="sm"
              >
                <Plus size={18} className="shrink-0 text-primary" />
                <span className="min-w-0 leading-tight">Create server</span>
              </CardButton>
              <CardButton
                onClick={() => {
                  showOwner(acct)
                  openDialog({ kind: 'add_server', tab: 'join' })
                }}
                tone="low"
                pad="sm"
              >
                <Compass size={18} className="shrink-0 text-primary" />
                <span className="min-w-0 leading-tight">Join server</span>
              </CardButton>
            </>
          )}
          {palette && (
            <CardButton
              onClick={() => {
                showOwner(acct)
                palette(acct)
              }}
              tone="low"
              pad="sm"
            >
              <Command size={18} className="shrink-0 text-primary" />
              <span className="min-w-0 leading-tight">Command palette</span>
              {paletteKey && (
                <Inset
                  as="kbd"
                  pad="xs"
                  inset="sides"
                  look="rounded-md edge-outline-variant font-sans text-xs text-on-surface-variant"
                  place="ml-auto shrink-0 max-sm:hidden"
                >
                  {paletteKey}
                </Inset>
              )}
            </CardButton>
          )}
          {(p2pOn || p2pBlocked) && (
            <>
              <CardButton
                data-p2p-action="contact"
                disabled={!!p2pBlocked}
                onClick={() => openCode('contact')}
                tone="p2p"
                pad="sm"
              >
                <UserPlus size={18} className="shrink-0 text-tertiary" />
                <span className="min-w-0 leading-tight">Add P2P contact</span>
              </CardButton>
              <CardButton
                data-p2p-action="join"
                disabled={!!p2pBlocked}
                onClick={() => openCode('invite')}
                tone="p2p"
                pad="sm"
              >
                <Waypoints size={18} className="shrink-0 text-tertiary" />
                <span className="min-w-0 leading-tight">Join P2P server</span>
              </CardButton>
            </>
          )}
        </Grid>
        {p2pBlocked && <p className="text-sm text-on-surface-variant">{p2pBlocked}</p>}
      </div>
      {asking && problem && (
        <p role="alert">
          {problem.error}{' '}
          {canAdd && problem.host && (
            <LinkButton onClick={() => openDialog({ kind: 'add_instance', origin: problem.host })}>
              Add <Name of={instanceAddress(problem.host)} />
            </LinkButton>
          )}
        </p>
      )}
      {asking && (
        <Row
          as="form"
          gap="sm"
          align="stretch"
          onSubmit={e => {
            e.preventDefault()
            submit()
          }}
        >
          <TextField
            autoFocus
            label="Username"
            labelShown={false}
            value={name}
            onChange={e => {
              setName(e.target.value)
              setProblem(null)
            }}
            onKeyDown={e => {
              if (e.key === 'Escape') setAsking(false)
              else if (enterKey(e)) {
                e.preventDefault()
                submit()
              }
            }}
            placeholder="username or username@host"
          />
          <Button type="submit" variant="filled" size="md" disabled={!name.trim()}>
            Message
          </Button>
        </Row>
      )}
    </Stack>
  )
}

// A box for a place's icon; P2P places get a dashed outline.
function PlaceGlyph({ p2p = false, children }: { p2p?: boolean; children: ReactNode }) {
  return (
    <span
      className={`flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-xl bg-surface-container-highest text-sm font-semibold text-on-surface-variant ${p2p ? 'border border-dashed border-tertiary' : ''}`}
    >
      {children}
    </span>
  )
}

// What a card's menu marks read and forgets.
type CardMenu = Pick<Extract<Target, { kind: 'card' }>, 'read' | 'markRead' | 'forget'>

// The identity a P2P place belongs to; null for a place of the instance.
const peerOf = (place: Place) => (isHosted(place) ? null : place.app)

// What leads a row of a list of places: a person, a channel's sign or a server's picture.
function RowGlyph({ face, dashed }: { face: RowFace; dashed: boolean }) {
  switch (face.kind) {
    case 'account':
      return <UserAvatar person={face.user} size={32} />
    case 'key':
      return <KeyAvatar person={identityPerson(face.ik, 'contact')} size={32} />
    case 'server':
      return (
        <PlaceGlyph>
          <span className="flex h-full w-full rounded-inherit text-on-surface">
            <ServerGlyph name={face.server} displayName={face.display} />
          </span>
        </PlaceGlyph>
      )
    case 'room':
      return (
        <PlaceGlyph p2p>
          <span className="flex h-full w-full rounded-inherit text-on-surface">
            <P2pServerGlyph pic={face.pic}>
              <ServerIcon
                seed={face.id}
                name={face.name}
                kind={face.icon}
                color={face.color}
                own={face.own}
              />
            </P2pServerGlyph>
          </span>
        </PlaceGlyph>
      )
    case 'channel':
    case 'none':
      return (
        <PlaceGlyph p2p={dashed}>
          {face.kind === 'channel' && face.voice ? <Volume2 size={16} /> : <Hash size={16} />}
        </PlaceGlyph>
      )
  }
}

// The place a visit was to: a conversation, or a server with the channel visited.
const visitedAt = (
  account: AccountSession,
  r: Recent
): { place: Place; channel: string | null; seen?: SeenNames } | null => {
  if (r.kind === 'dm') return { place: HostedDm.open(account, r.dmId), channel: null }
  if (r.kind === 'channel')
    return {
      place: HostedServer.open(account, r.server),
      channel: String(r.channelId),
      seen: { channel: r.channel, server: r.serverName },
    }
  const app = account.identities.get(r.local ?? 'main')
  if (!app) return null
  return r.ch === null
    ? { place: P2pDm.open(app, r.room), channel: null }
    : { place: P2pRoom.open(app, r.room), channel: r.ch }
}

// One Jump back in row: a channel or a conversation, of the instance or P2P.
function RecentItem({
  id,
  place,
  rows,
  channel,
  seen,
}: {
  id: string
  place: Place
  rows: PlaceRow
  channel: string | null
  seen?: SeenNames
}) {
  const acct = useAccount()
  const row = useLive(rows.row(channel, seen))
  const say = useNameLabels()
  const navigate = () => {
    showOwner(acct, peerOf(place))
    rows.open(channel)
  }
  const { label, where } = row
  const title =
    label.kind === 'name'
      ? say(label.of, row.generic)
      : say.line(row.generic, () =>
          typeof where === 'string'
            ? say.covered(label.text, row.generic, label.own)
            : labelWith`${say.covered(label.text, row.generic, label.own)}, ${say(where)}`
        )
  return (
    <ListRow
      data-recent={id}
      onClick={navigate}
      title={title}
      {...longPress((x, y) =>
        openActionMenu(
          x,
          y,
          {
            kind: 'card',
            key: id,
            open: navigate,
            read: rows.read(channel),
            markRead: () => rows.markRead(channel),
            forget: acct.lifetime.inSession(() => acct.home.forgetRecent(id)),
          },
          undefined,
          acct,
          peerOf(place) ?? undefined
        )
      )}
      leading={<RowGlyph face={row.face} dashed={!isHosted(place)} />}
      label={
        <span className={row.unread || row.pings ? 'font-semibold' : undefined}>
          {label.kind === 'name' ? (
            <Name of={label.of} />
          ) : (
            <Covered what="channel">
              <Masked text={label.text} own={label.own} />
            </Covered>
          )}
        </span>
      }
      description={
        <Row as="span" gap="xs">
          <span className="truncate">
            {typeof where === 'string' ? where : <Name of={where} />}
          </span>
          {row.peer && <P2pBadge />}
        </Row>
      }
      trailing={<UnreadMark unread={row.unread} pings={row.pings} />}
    />
  )
}

function RecentRow({ recent }: { recent: Recent }) {
  const acct = useAccount()
  const at = visitedAt(acct, recent)
  const rows = at ? featureAt(placeRow, at.place) : null
  if (!at || !rows || isUnsupported(rows)) return null
  const peer = peerOf(at.place)
  const item = (
    <RecentItem
      id={recentKey(recent)}
      place={at.place}
      rows={rows}
      channel={at.channel}
      seen={at.seen}
    />
  )
  return peer ? <P2pProvider identity={peer}>{item}</P2pProvider> : item
}

const p2pPlaceKeys = (st: Pick<P2pState, 'rooms' | 'servers' | 'contacts'>, local?: string) =>
  new Set(placesOf(st).map(p => recentKey({ kind: 'p2p', room: p.room, ch: p.ch, at: 0, local })))

function JumpBackIn({ recents, action }: { recents: Recent[]; action?: ReactNode }) {
  const account = useAccount()
  const source = useMemo(() => {
    const hold = holder<string[]>()
    const snapshot = () =>
      hold(
        account.identities
          .list()
          .flatMap(app => Array.from(p2pPlaceKeys(app.useP2p.getState(), app.localId)))
      )
    const subscribe = (notify: () => void) => {
      let stops: (() => void)[] = []
      const bind = () => {
        stops.forEach(stop => stop())
        stops = account.identities.list().map(app => app.useP2p.subscribe(notify))
        notify()
      }
      const off = account.identities.subscribe(bind)
      bind()
      return () => {
        off()
        stops.forEach(stop => stop())
      }
    }
    return { snapshot, subscribe }
  }, [account])
  const peerPlaces = useSyncExternalStore(source.subscribe, source.snapshot, source.snapshot)
  const joined = useStore(s => s.me?.servers)
  const serversMore = useStore(s => s.serversMore)
  const dms = useStore(s => s.dms)
  const details = useStore(s => s.servers)
  const viewed = useP2pApp()
  const p2pRooms = useP2p(s => s.rooms)
  const p2pServers = useP2p(s => s.servers)
  const contacts = useP2p(s => s.contacts)
  const shown = useMemo(() => {
    const at = {
      servers: new Set((joined ?? []).map(x => x.name)),
      serversMore,
      dmIds: new Set(dms.map(d => d.id)),
      channels: Object.fromEntries(
        Object.entries(details).map(([name, d]) => [name, d.channels.map(c => c.id)])
      ),
      p2p: new Set<string>([
        ...p2pPlaceKeys({ rooms: p2pRooms, servers: p2pServers, contacts }, viewed?.localId),
        ...peerPlaces,
      ]),
    }
    return recents.filter(r => recentShown(r, at)).slice(0, RECENTS_SHOWN)
  }, [
    recents,
    joined,
    serversMore,
    dms,
    details,
    p2pRooms,
    p2pServers,
    contacts,
    viewed,
    peerPlaces,
  ])
  return (
    <Card title="Jump back in" action={action} icon={<House size={18} />}>
      {shown.length === 0 ? (
        <Empty>Channels and DMs you open show up here.</Empty>
      ) : (
        <Stack gap="none">
          {shown.map(r => (
            <RecentRow key={recentKey(r)} recent={r} />
          ))}
        </Stack>
      )}
    </Card>
  )
}

// One Unread row, instance or P2P: a place, what is unread there, open and mark as read.
function UnreadRow({
  id,
  glyph,
  name,
  peer,
  badge,
  detail,
  pings,
  open,
  mark,
  markLabel,
  card,
}: {
  id: string
  glyph: ReactNode
  // A place's name, or the app's own words for a kind of place.
  name: NameValue | string
  // The identity the row belongs to; null for the account's own.
  peer: P2pApp | null
  badge: boolean
  detail: string
  pings: number
  open: () => void
  mark: () => void
  markLabel: Label
  card: () => CardMenu
}) {
  const acct = useAccount()
  const navigate = () => {
    showOwner(acct, peer)
    open()
  }

  return (
    <Row
      gap="2xs"
      data-unread-server={id}
      wrap
      {...longPress((x, y) =>
        openActionMenu(
          x,
          y,
          { kind: 'card', key: id, open: navigate, ...card() },
          undefined,
          acct,
          peer ?? undefined
        )
      )}
    >
      <ListRow
        onClick={navigate}
        leading={<span data-place-glyph="">{glyph}</span>}
        label={
          <Row as="span" gap="xs" wrap>
            {typeof name === 'string' ? (
              <span className="truncate font-semibold">{name}</span>
            ) : (
              <Name of={name} look="truncate font-semibold" />
            )}
            {badge && <P2pBadge />}
          </Row>
        }
        description={detail}
        trailing={<PingBadge count={pings} />}
        place="flex-1"
        wrap
      />
      <IconButton
        icon={CheckCheck}
        label={markLabel}
        tooltip="Mark as read"
        onClick={mark}
        place="ml-auto"
      />
    </Row>
  )
}

const serverDetail = (channels: number, pings: number) =>
  channels > 0 ? `${channels} unread ${channels === 1 ? 'channel' : 'channels'}` : pingLabel(pings)

type ServerPlace = HostedServer | P2pRoom

// A server or a room with something unread.
function ServerUnreadItem({
  place,
  rows,
  pings,
  channels,
}: {
  place: ServerPlace
  rows: PlaceRow
  pings: number
  channels: number
}) {
  const row = useLive(rows.row(null))
  const called = row.label.kind === 'name' ? row.label.of : serverCalled(row.label.text)
  const shown = useNameLabel(called, row.generic)
  return (
    <UnreadRow
      id={isHosted(place) ? place.server : `p2p:${place.room}`}
      glyph={<RowGlyph face={row.face} dashed={!isHosted(place)} />}
      name={called}
      peer={peerOf(place)}
      badge={row.peer}
      detail={serverDetail(channels, pings)}
      pings={pings}
      open={() => rows.open(null)}
      mark={() => rows.markRead(null)}
      markLabel={labelWith`Mark ${shown} as read`}
      card={() => ({ read: rows.read(null), markRead: () => rows.markRead(null) })}
    />
  )
}

function ServerUnreadRow({
  place,
  pings,
  channels,
}: {
  place: ServerPlace
  pings: number
  channels: number
}) {
  const rows = featureAt(placeRow, place)
  return isUnsupported(rows) ? null : (
    <ServerUnreadItem place={place} rows={rows} pings={pings} channels={channels} />
  )
}

// A holder's conversations with something unread, as one row.
function DirectUnreadRow({ holder, pings }: { holder: Holder; pings: number }) {
  const unread = featureOf(unreadPlaces, holder)
  if (isUnsupported(unread)) return null
  const { direct } = unread
  return (
    <UnreadRow
      id={direct.key}
      glyph={
        <PlaceGlyph p2p={direct.peer}>
          <MessageCircle size={16} className="text-on-surface" />
        </PlaceGlyph>
      }
      name={direct.name}
      peer={holder.kind === 'p2pIdentity' ? holder.app : null}
      badge={direct.peer}
      detail={pings > 0 ? pingLabel(pings) : 'Unread messages'}
      pings={pings}
      open={direct.open}
      mark={direct.markRead}
      markLabel={direct.markLabel}
      card={() => ({ read: direct.read(), markRead: direct.markRead })}
    />
  )
}

const NOTHING_UNREAD: Live<UnreadPlacesState> = constant({
  ready: true,
  direct: { unread: false, pings: 0 },
  servers: [],
})

// What is unread across the places of `holder`; nothing for none.
const useUnreadPlaces = (holder: Holder | null) => {
  const unread = holder ? featureOf(unreadPlaces, holder) : null
  const known = unread && !isUnsupported(unread) ? unread : null
  return { unread: known, state: useLive(known?.state ?? NOTHING_UNREAD) }
}

const directShown = (state: UnreadPlacesState) => state.direct.unread || state.direct.pings > 0

const anyUnread = (state: UnreadPlacesState) => directShown(state) || state.servers.length > 0

const UNREAD_SHOWN = 6

function UnreadSummary() {
  const identity = useP2pApp()
  const p2pMarkAll = identity?.p2pMarkAll

  const acct = useAccount()
  const askMarkAllRead = useStore(s => s.askMarkAllRead)
  const [all, setAll] = useState(false)
  const account = HostedAccount.of(acct)
  const peer = identity ? P2pIdentity.of(identity) : null
  const mine = useUnreadPlaces(account).state
  const theirs = useUnreadPlaces(peer).state
  const servers = [...mine.servers, ...theirs.servers].map(r => (
    <ServerUnreadRow key={r.place.id} {...r} />
  ))
  const rows = all ? servers : servers.slice(0, UNREAD_SHOWN)
  const any = anyUnread(mine) || anyUnread(theirs)
  return (
    <Card
      title="Unread"
      icon={<Bell size={18} />}
      action={
        any && (
          <IconButton
            icon={CheckCheck}
            label="Mark all as read"
            onClick={() => askMarkAllRead(p2pMarkAll?.())}
          />
        )
      }
    >
      {!mine.ready && !any ? (
        <RowsSkeleton rows={2} label="Loading unread messages" />
      ) : !any ? (
        <Empty>Nothing unread.</Empty>
      ) : (
        <Stack gap="none">
          {directShown(mine) && <DirectUnreadRow holder={account} pings={mine.direct.pings} />}
          {peer && directShown(theirs) && (
            <DirectUnreadRow holder={peer} pings={theirs.direct.pings} />
          )}
          {rows}
          {servers.length > UNREAD_SHOWN && (
            <Button onClick={() => setAll(a => !a)} place="self-start">
              {all ? 'Show less' : `Show ${servers.length - UNREAD_SHOWN} more`}
            </Button>
          )}
        </Stack>
      )}
    </Card>
  )
}

function PinnedDmRow({ row, chat }: { row: PinnedConversation; chat: Conversation }) {
  const state = useLive(chat.state)
  const { place, key } = row
  const title = useNameLabel(state.name, 'Direct message')
  const group = pinGroup(place)
  if (!state.ready) return null
  return (
    <ListRow
      data-pinned-dm={key}
      title={title}
      onClick={() => {
        showOwner(place.account, place.kind === 'p2pDm' ? place.app : undefined)
        chat.open('dms')
      }}
      {...longPress((x, y) => chat.menu(x, y, 'home'), {
        group,
        key,
        zones: zone => zone === group,
        onDrop: ({ index }) => row.move(index),
      })}
      leading={
        state.face.kind === 'account' ? (
          <UserAvatar person={state.face.user} size={32} />
        ) : (
          <KeyAvatar person={identityPerson(state.face.ik, 'contact')} size={32} />
        )
      }
      label={
        <Name of={state.name} look={state.unread || state.pings ? 'font-semibold' : undefined} />
      }
      description={
        state.self ? (
          'Notes to yourself'
        ) : state.face.kind === 'account' ? (
          <Name of={handleName(state.face.user.username)} before="@" />
        ) : (
          <P2pBadge />
        )
      }
      trailing={
        <DmEnd
          peer={place.kind === 'p2pDm'}
          typers={state.typers}
          unread={state.unread}
          pings={state.pings}
        />
      }
    />
  )
}

const pinGroup = (place: HostedDm | P2pDm) =>
  `home_dm:${place.account.renderKey}:${place.kind === 'p2pDm' ? place.app.localId : 'hosted'}:${place.kind}`

const NO_PINS = constant<PinnedConversation[]>([])
function usePins(holder: Holder | null) {
  const pins = holder && featureOf(pinnedConversations, holder)
  return useLive(pins && !isUnsupported(pins) ? pins : NO_PINS)
}

function PinnedDms({ action, actor }: { action?: ReactNode; actor?: HomeActor } = {}) {
  const account = useAccount()
  const peer = useP2pApp()
  const hosted = usePins(actor?.peer ? null : HostedAccount.of(account))
  const remote = usePins(peer && (!actor || actor.peer) ? P2pIdentity.of(peer) : null)
  const dragging = useDrag(s => s.group)
  return (
    <Card title="Pinned DMs" action={action} icon={<Pin size={18} />}>
      {!hosted.length && !remote.length ? (
        <Empty>Pin a DM from its menu to keep it here.</Empty>
      ) : (
        [hosted, remote]
          .filter(rows => rows.length)
          .map(rows => {
            const group = pinGroup(rows[0].place)
            return (
              <div ref={dragScope} key={group}>
                <div
                  data-drop-zone={group}
                  className={`flex flex-col rounded-xl ${dragging === group ? 'bg-primary-container/30' : ''}`}
                >
                  {rows.slice(0, PINNED_SHOWN).map(row => {
                    const chat = featureAt(conversation, row.place)
                    return isUnsupported(chat) ? null : (
                      <PinnedDmRow key={row.key} row={row} chat={chat} />
                    )
                  })}
                </div>
              </div>
            )
          })
      )}
    </Card>
  )
}

const P2P_ROW_ICONS = { requests: MessageCircle, invites: Compass, asks: Users } as const

function P2pCard({ actor }: { actor?: HomeActor } = {}) {
  const unique = useId()
  const heading = actor ? unique : 'home-p2p'
  const identity = useP2pApp()
  const p2p = identity?.p2p
  const p2pDm = identity?.p2pDm

  const acct = useAccount()

  const card = useP2pCard()
  const error = useP2p(s => s.error)
  const me = useP2p(s => s.me)
  const say = useNameLabels()
  return (
    <section
      data-p2p-home
      aria-labelledby={heading}
      onClickCapture={
        actor
          ? e => {
              const button = (e.target as HTMLElement).closest('button')
              if (button && !button.hasAttribute('data-peer-code'))
                showOwner(actor.account, actor.peer)
            }
          : undefined
      }
      className="min-w-0 rounded-2xl border-2 border-dashed border-tertiary/70 bg-surface-container-low"
    >
      <Inset pad="sm" gap="xs">
        <Line>
          <Row gap="xs" lineGap="3xs" wrap>
            <Stack gap="2xs" place="grow basis-40">
              <Row gap="xs" lineGap="3xs" wrap>
                <Row
                  as="h2"
                  id={heading}
                  gap="none"
                  place="grow basis-32"
                  look="max-w-max font-medium text-on-surface"
                >
                  {actor ? (
                    <AccountTag row={actor.row} name={actor.instance} />
                  ) : (
                    <span className="min-w-0 wrap-anywhere">Peer-to-peer</span>
                  )}
                </Row>
                <P2pBadge />
              </Row>
              {card.state !== 'off' && card.state !== 'elsewhere' && (
                <p
                  data-p2p-home-status={card.state}
                  className="text-sm wrap-anywhere text-on-surface-variant"
                >
                  <span className="font-medium text-on-surface">
                    <LabelText text={card.status} />
                  </span>
                  {card.state === 'online' && ` \u00b7 ${onlineText(card.online)}`}
                </p>
              )}
            </Stack>
            <Button onClick={() => p2p?.openHome()} place="ml-auto shrink-0">
              Open
            </Button>
          </Row>
        </Line>
        {card.state === 'off' ? (
          <>
            <Line>
              <p className="text-sm text-on-surface-variant">
                P2P is off. Turn it on to message contacts directly, device to device.
              </p>
            </Line>
            {error && (
              <Line>
                <p role="alert" className="text-sm text-error">
                  <LabelText text={error} />
                </p>
              </Line>
            )}
            <Controls>
              <Button
                variant="filled"
                size="md"
                onClick={() => p2p?.openDialog({ kind: 'enable' })}
              >
                Turn on P2P
              </Button>
            </Controls>
          </>
        ) : card.state === 'elsewhere' ? (
          <ElsewhereNotice />
        ) : (
          <>
            {card.note && (
              <Line>
                <p data-p2p-home-note className="text-sm break-words text-on-surface-variant">
                  {card.note}
                </p>
              </Line>
            )}
            {cardRows(card).map(row => {
              const Icon = P2P_ROW_ICONS[row.id]
              return (
                <ListRow
                  key={row.id}
                  data-p2p-home-row={row.id}
                  onClick={() => p2p?.openHome()}
                  leading={
                    <PlaceGlyph p2p>
                      <Icon size={16} className="text-on-surface" />
                    </PlaceGlyph>
                  }
                  label={<span className="font-semibold">{row.text}</span>}
                />
              )
            })}
            {card.top.length > 0 && (
              <Line>
                <Row as="ul" aria-label="Online contacts" gap="sm" align="stretch" wrap>
                  {card.top.map(c => {
                    const label = labelWith`Message ${say(p2pName(displayName(c)), 'contact')}`
                    return (
                      <li key={c.ik} className="flex">
                        <MediaButton
                          data-p2p-home-contact={c.ik}
                          title={label}
                          onClick={() => void p2pDm?.openDm(c.ik)}
                          {...longPress((x, y) =>
                            openActionMenu(x, y, { kind: 'p2p_contact', c, me }, {}, acct, identity)
                          )}
                          shape="round"
                          label={label}
                        >
                          <KeyAvatar person={identityPerson(c.ik, 'contact')} />
                          <PresenceDot presence="online" />
                        </MediaButton>
                      </li>
                    )
                  })}
                </Row>
              </Line>
            )}
            {card.state !== 'starting' && (
              <Row gap="xs" lineGap="3xs" wrap>
                <Button
                  icon={UserPlus}
                  data-peer-code
                  onClick={() =>
                    identity && openPeerLink(acct, { kind: 'contact' }, identity, client.shown())
                  }
                >
                  Add contact
                </Button>
                <Button icon={QrCode} onClick={() => p2p?.openDialog({ kind: 'add', tab: 'mine' })}>
                  Show my code
                </Button>
                <Button
                  icon={Waypoints}
                  data-peer-code
                  onClick={() =>
                    identity && openPeerLink(acct, { kind: 'invite' }, identity, client.shown())
                  }
                >
                  Join P2P server
                </Button>
              </Row>
            )}
          </>
        )}
      </Inset>
    </section>
  )
}

function GetStarted({ className = '' }: { className?: string }) {
  const openDialog = useStore(s => s.openDialog)
  const openFriends = useStore(s => s.openFriends)
  return (
    <Card title="Get started" icon={<House size={18} />} className={className}>
      <Line>
        <p className="text-sm text-on-surface-variant">
          Join a server to start chatting, or add a friend to message them.
        </p>
      </Line>
      <Controls>
        <ActionGrid label="Get started">
          <Button
            variant="tonal"
            size="md"
            onClick={() => openDialog({ kind: 'add_server', tab: 'join' })}
          >
            Join a server
          </Button>
          <Button
            variant="tonal"
            size="md"
            onClick={() => openDialog({ kind: 'add_server', tab: 'create' })}
          >
            Create a server
          </Button>
          <Button variant="tonal" size="md" onClick={() => openFriends('add')}>
            Add a friend
          </Button>
        </ActionGrid>
      </Controls>
    </Card>
  )
}

function GuestHome() {
  const router = useRouter()
  const openDialog = useStore(s => s.openDialog)
  const loginAccount = useAccount()
  const signup = useStore(s => passwordSignup(s.settings))
  const line = useStore(s => guestHomeLine(s.settings))
  const benefits = useStore(s => accountBenefits(s.settings))
  return (
    <Stack gap="md">
      <Surface tone="plain" radius="none" pad="2xs" gap="2xs">
        <h1 className="text-xl font-semibold text-on-surface sm:text-2xl">Welcome</h1>
        <p className="text-sm text-on-surface-variant">{line}</p>
      </Surface>
      <Grid cols={{ base: 1, md: 2 }} gap="md">
        <Card title="Browse servers" icon={<Compass size={18} />}>
          <Line>
            <p className="text-sm text-on-surface-variant">
              Enter a server name to open it. The name is the invite code.
            </p>
          </Line>
          <Controls>
            <Button
              variant="filled"
              size="md"
              onClick={() => openDialog({ kind: 'add_server', tab: 'join' })}
            >
              Find a server
            </Button>
          </Controls>
        </Card>
        <Card title={signup ? 'Create an account' : 'Log in'} icon={<LogIn size={18} />}>
          <Line>
            <p className="text-sm text-on-surface-variant">
              {signup ? 'Sign up' : 'Log in'} to {benefits}
            </p>
          </Line>
          <Controls>
            <Button
              variant="filled"
              size="md"
              onClick={() => {
                if (!client.show(loginAccount, 'none')) return
                logoutForLogin(loginAccount)
                router.replace(signup ? '/login?mode=register' : '/login')
              }}
            >
              {signup ? 'Sign up' : 'Log in'}
            </Button>
          </Controls>
        </Card>
      </Grid>
    </Stack>
  )
}

function HomeActorLabel({ actor }: { actor: HomeActor }) {
  return (
    <>
      <AccountTag row={actor.row} name={actor.instance} />
      <Name of={instanceName(actor.instance)} look="truncate text-xs" />
    </>
  )
}
function ActorChips({
  accounts,
  active,
  onPick,
}: {
  accounts: HomeActor[]
  active: HomeActor
  onPick: (key: string) => void
}) {
  if (accounts.length < 2) return null
  return (
    <Row aria-label="Account" gap="2xs" align="stretch" wrap place="max-w-full">
      {accounts.map(actor => (
        <Chip key={actor.key} onClick={() => onPick(actor.key)} on={actor === active} plain>
          <HomeActorLabel actor={actor} />
        </Chip>
      ))}
    </Row>
  )
}
function GroupUnread({ actor }: { actor: HomeActor }) {
  const holder = actor.peer ? P2pIdentity.of(actor.peer) : HostedAccount.of(actor.account)
  const { unread, state } = useUnreadPlaces(holder)
  const [all, setAll] = useState(false)
  const servers = state.servers.map(r => <ServerUnreadRow key={r.place.id} {...r} />)
  if (!anyUnread(state)) return null
  return (
    <section data-home-unread-owner={actor.key}>
      <Inset as="h3" row gap="2xs" pad="sm" inset="chip">
        <HomeActorLabel actor={actor} />
        <IconButton
          icon={CheckCheck}
          label="Mark all as read"
          size="sm"
          place="ml-auto"
          onClick={() => unread?.markAll()}
        />
      </Inset>
      {directShown(state) && <DirectUnreadRow holder={holder} pings={state.direct.pings} />}
      {all ? servers : servers.slice(0, UNREAD_SHOWN)}
      {servers.length > UNREAD_SHOWN && (
        <Button onClick={() => setAll(!all)}>{all ? 'Show less' : 'Show more'}</Button>
      )}
    </section>
  )
}
function AccountHistory({ action }: { action: ReactNode }) {
  const recents = useHome(s => s.prefs.recents)
  return <JumpBackIn recents={recents} action={action} />
}
function AccountCard({
  accounts,
  kind,
}: {
  accounts: HomeActor[]
  kind: 'recent' | 'inbox' | 'pinned'
}) {
  const [chosen, setChosen] = useState('')
  const actor = accounts.find(a => a.key === chosen) ?? accounts[0]
  const choices = <ActorChips accounts={accounts} active={actor} onPick={setChosen} />
  return (
    <ActorScope key={actor.key} actor={actor}>
      {kind === 'recent' ? (
        <AccountHistory action={choices} />
      ) : kind === 'pinned' ? (
        <PinnedDms action={choices} actor={actor} />
      ) : (
        <Card title="Inbox" icon={<Bell size={18} />} action={choices}>
          <InboxPreview max={INBOX_SHOWN} beforeOpen={() => showOwner(actor.account)} />
        </Card>
      )}
    </ActorScope>
  )
}
function MultiHome({ actors }: { actors: HomeActor[] }) {
  const shown = useAccount()
  const canAdd = useAddingAllowed()
  const streamer = useStore(s => s.streamer)
  const accounts = actors
    .filter(a => !a.peer)
    .sort((a, b) => Number(b.account === shown) - Number(a.account === shown))
  const identities = actors.filter(a => a.peer)
  const [chosen, setChosen] = useState('')
  const actor = actors.find(a => a.key === chosen) ?? actors.find(a => a.row.active) ?? accounts[0]
  const peers = actor.account.identities
  const quickIdentity = () =>
    actor.peer ?? peers.list().find(app => app.useP2p.getState().enabled) ?? peers.get() ?? null
  const identity = useSyncExternalStore(peers.subscribe, quickIdentity, quickIdentity)
  const picker = (
    <Surface
      as="label"
      row
      pad="sm"
      inset="sides"
      gap="xs"
      tone="base"
      radius="full"
      fit
      text="sm"
      place="inline-flex min-h-8"
    >
      As <ActorAvatar row={actor.row} size={20} />
      <NameSelect
        aria-label="As"
        className="min-w-0 truncate bg-surface-container"
        value={actor.key}
        onChange={e => setChosen(e.target.value)}
      >
        {actors.map(a => (
          <option value={a.key} key={a.key}>
            {streamer
              ? a.peer
                ? 'P2P identity'
                : 'Account'
              : (a.peer
                  ? a.row.display + ' · P2P · ' + a.row.username
                  : (a.row.username ?? 'Guest')) +
                ' on ' +
                a.instance}
          </option>
        ))}
      </NameSelect>
    </Surface>
  )
  const total = accounts.reduce((n, a) => n + a.account.counts.value(), 0)
  return (
    <Stack gap="md">
      <Greeting total={total} accounts={accounts.length} />
      <Row gap="xs" role="group" aria-label="Accounts" place="overflow-x-auto">
        {actors.map(a => (
          <CardButton
            key={a.key}
            onClick={() => void switchActor(a.row, shown)}
            place="shrink-0 max-w-full"
            tone="low"
            pad="sm"
            pressed={a.row.active}
          >
            <span className="flex min-w-0 flex-col">
              <Row as="span" gap="2xs">
                <HomeActorLabel actor={a} />
              </Row>
              <Row as="span" gap="2xs" text="xs">
                {a.row.status} {a.row.badge > 0 && <PingBadge count={a.row.badge} />}
              </Row>
            </span>
          </CardButton>
        ))}
        {canAdd && (
          <Button
            onClick={() => shown.store.getState().openDialog({ kind: 'add_instance' })}
            place="shrink-0"
          >
            <span className="whitespace-nowrap">Add an instance</span>
          </Button>
        )}
      </Row>
      <AccountProvider session={actor.account} key={actor.key}>
        {actor.row.username ? (
          <P2pProvider identity={identity}>
            <QuickActions as={picker} accounts={accounts} actor={actor.peer} />
            <UpcomingEvents only={actor.peer ? 'peer' : 'hosted'} />
          </P2pProvider>
        ) : (
          <>
            {picker}
            <GuestHome />
          </>
        )}
      </AccountProvider>
      <Grid cols={{ base: 1, lg: 2 }} gap="md" align="start">
        <Card title="Unread" icon={<Bell size={18} />}>
          <Stack gap="md">
            {actors.map(a => (
              <ActorScope key={a.key} actor={a}>
                <GroupUnread actor={a} />
              </ActorScope>
            ))}
            <Inset
              as="p"
              pad="sm"
              inset="sides"
              text="sm"
              ink="muted"
              look="only:flex"
              place="hidden"
            >
              Nothing unread.
            </Inset>
          </Stack>
        </Card>
        {identities.length > 0 && (
          <Stack gap="sm">
            {identities.map(a => (
              <ActorScope key={a.key} actor={a}>
                {identities.length < 3 ? (
                  <P2pCard actor={a} />
                ) : (
                  <Surface
                    pad="sm"
                    tone="plain"
                    radius="lg"
                    look="border border-dashed border-tertiary"
                  >
                    <details>
                      <summary className="cursor-pointer">
                        <Row as="span" gap="2xs" place="inline-flex max-w-full">
                          <HomeActorLabel actor={a} />
                        </Row>
                      </summary>
                      <P2pCard actor={a} />
                    </details>
                  </Surface>
                )}
              </ActorScope>
            ))}
          </Stack>
        )}
        <AccountCard accounts={accounts} kind="recent" />
        <AccountCard accounts={accounts} kind="inbox" />
        <AccountCard accounts={[...accounts, ...identities]} kind="pinned" />
        <Card title="Friends" icon={<Users size={18} />} className="lg:col-span-2">
          <FriendsSection max={5} />
        </Card>
      </Grid>
    </Stack>
  )
}
function HomeContent({ member }: { member: boolean }) {
  const actors = useHomeActors()
  if (actors.length > 1 && (member || actors.some(a => a.row.active)))
    return <MultiHome actors={actors} />
  return member ? <MemberHome /> : <GuestHome />
}

function MemberHome() {
  const acct = useAccount()
  const recents = useHome(s => s.prefs.recents)
  const otherDms = useStore(s => s.dms.filter(d => !d.is_self).length)
  const servers = useStore(s => s.me?.servers.length ?? 0)
  const identity = useP2pApp()
  const mine = useUnreadPlaces(HostedAccount.of(acct)).state
  const theirs = useUnreadPlaces(identity ? P2pIdentity.of(identity) : null).state
  const unread = anyUnread(mine) || anyUnread(theirs)
  const p2pOn = useStore(s => s.settings.p2p)
  const peerPins = usePins(identity ? P2pIdentity.of(identity) : null)
  const fresh = isNewAccount(recents.length, otherDms, servers)
  const showUnread = !fresh || unread
  const inbox = (
    <Card title="Inbox" icon={<Bell size={18} />}>
      <InboxPreview max={INBOX_SHOWN} />
    </Card>
  )
  const friends = (
    <Card title="Friends" icon={<Users size={18} />}>
      <FriendsSection max={5} />
    </Card>
  )
  return (
    <Stack gap="md">
      <Greeting unread={unread} />
      <QuickActions fresh={fresh} />
      <UpcomingEvents />
      {p2pOn ? (
        <>
          {fresh && <GetStarted />}
          <Grid cols={{ base: 1, lg: 2 }} gap="md" align="start">
            <div className="split-column lg:order-2">
              {showUnread && <UnreadSummary />}
              <P2pCard />
            </div>
            <div className="split-column">
              {!fresh && <JumpBackIn recents={recents} />}
              {inbox}
              {(!fresh || peerPins.length > 0) && <PinnedDms />}
              {friends}
            </div>
          </Grid>
        </>
      ) : (
        <Grid cols={{ base: 1, lg: 2 }} gap="md">
          {fresh ? <GetStarted className="lg:col-span-2" /> : <JumpBackIn recents={recents} />}
          {showUnread && <UnreadSummary />}
          {inbox}
          {(!fresh || peerPins.length > 0) && <PinnedDms />}
          {friends}
        </Grid>
      )}
      <Tips />
    </Stack>
  )
}

// Home: shown when no channel or DM is open.
export function HomePage({ onMenu }: { onMenu: () => void }) {
  const guest = useStore(s => s.guest)
  const signedIn = useStore(s => s.me !== null)
  const browsing = useStore(s => s.serverBrowser) && signedIn && !guest
  const feed = useStore(s => s.feedOpen && feedAvailable(s))
  const letters = useStore(s => s.lettersOpen && canOpenLetters(s))
  const goHome = useStore(s => s.goHome)
  const menuPings = useStore(allPings)
  return (
    <main data-home className="vt-desktop relative flex h-full min-w-0 flex-1 flex-col bg-surface">
      <Inset
        as="header"
        row
        pad="sm"
        inset="sides"
        gap="xs"
        border="bottom"
        look="min-h-12"
        place="shrink-0"
      >
        <IconButton
          icon={Menu}
          label="Menu"
          tooltip={menuPings ? labelWith`Menu, ${pingLabel(menuPings)}` : undefined}
          onClick={onMenu}
          place="md:hidden"
        >
          <PingBadge
            count={menuPings}
            className="absolute -top-1 -right-1.5 border-2 border-surface"
          />
        </IconButton>
        <span className="hidden sm:inline-flex">
          <Row as="span" gap="sm">
            <House size={18} className="text-on-surface-variant" />
            <span className="font-medium">Home</span>
          </Row>
        </span>
        <ViewActorTag />
        <Row gap="xs" place="ml-auto shrink-0">
          <span className="hidden sm:inline-flex">
            <StatusClock />
          </span>
          {signedIn && !guest && <InboxButton />}
          <PaletteButton />
        </Row>
      </Inset>
      {letters ? (
        <LettersPage />
      ) : feed ? (
        <NewsPage back={() => goHome()} />
      ) : browsing ? (
        <ServerBrowser back={() => goHome()} />
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto">
          <Inset pad="md" safe place="mx-auto w-full max-w-5xl">
            <Stack gap="md">
              {signedIn && !guest && <TourCard />}
              <HomeContent member={signedIn && !guest} />
            </Stack>
          </Inset>
        </div>
      )}
    </main>
  )
}
