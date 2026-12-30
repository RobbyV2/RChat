'use client'
import { useChannelKeys, useServerKeys } from './channel_keys'
import { accountLabel, instanceName } from '../lib/names'
import { Name, NameInput, NameSelect } from './name'
import { useP2pApp, useP2p, P2pProvider } from '../lib/client/p2p_react'

import { useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { ChevronDown, Inbox, Pin, Plus, UserPlus, X } from 'lucide-react'
import { badgePings, railOrder, scopeUnread, useStore } from '../lib/store'
import { DmListControl, useHeldOrder } from './dm_list_control'
import { isGuestName } from '../lib/guest_voice'
import { dmSections, type DmSections } from '../lib/nav_layout'
import {
  clearDmFilters,
  dmListPrefs,
  dmRows,
  filtersOn,
  unreadDmIds,
  unreadListed,
} from '../lib/dm_list'
import { composing, enterKey } from '../lib/keys'
import { dmBlocks } from '../lib/client/dm_blocks'
import { routeName } from '../lib/client/route_name'
import { client } from '../lib/client/client'
import { ownInstance } from '../lib/instances'
import { createSwitcherSource, type SwitcherRow } from '../lib/client/switcher_rows'
import { switchActor, switcherSession } from '../lib/client/switch_actor'
import type { AccountSession } from '../lib/client/session'
import { useAddingAllowed } from './add_instance'
import { AccountProvider, useAccount, useStoreApi } from '../lib/client/react'
import { type DmSummary } from '../lib/types'
import { PlaceHeader } from './server_header'
import { ChannelList } from './channel_list'
import { useLoaded, useLooks } from '../lib/place/use_looks'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { channels as channelsFeature, noChannels } from '../lib/place/channels'
import { FriendsEntry } from './friends'
import { dragScope, useDrag } from './drag'
import { VoiceDock } from './voice_grid'
import { TrustChip } from './trust/status_chip'
import { Button, IconButton, LinkButton, SideRow } from './controls'
import { NavigationList, Row, Surface, Stack } from './layout'
import { SidebarRows } from './layout/panel_list'
import { Sentinel, smallFieldCls } from './ui'
import { PingBadge } from './ping_badge'
import { scopePings } from '../lib/pings'
import { ServerEventsButton } from './room/event_feed'
import { useHostedServer, useLive } from '../lib/place/react'

import { addsContacts } from '../lib/p2p/conversations'
import { PeerConversationList } from './p2p/conversation_list'
import { requests } from '../lib/p2p/contacts'
import { ConversationRow } from './conversation_row'
import { UnreadEdges } from './unread_edges'
import { unreadTarget } from '../lib/unread_edges'
import { railActivity } from '../lib/client/rail_activity'
import { HostedDm } from '../lib/place/place'
import { P2pBadge } from './p2p/p2p_badge'
import { ChannelListSkeleton, DmListSkeleton } from './skeletons'
import { visibleVoiceUsers } from '../lib/place/voice'
import { look } from '../lib/motion/play'

// Use the rows' own current and unmuted unread markers. The leading bar takes
// no space, so switching conversations doesn't move the names or drag targets.
const base = [
  '@container/navigation flex h-full w-drawer-channels shrink-0 flex-col bg-surface-container-low text-on-surface md:w-pane-channels',
  '**:current:relative **:current:before:absolute **:current:before:inset-y-2 **:current:before:start-0',
  '**:current:before:w-1 **:current:before:rounded-full **:current:before:bg-primary',
  '**:data-unread-target:font-semibold **:data-unread-target:not-current:text-on-surface',
  '**:data-pane-toggle:hover-idle:bg-on-surface/8 **:data-pane-toggle:focus-visible:text-on-surface',
].join(' ')

const categoryProps = () => ({ 'data-pane-toggle': '' })

export function DmRow({
  dm,
  active,
  shown,
}: {
  dm: DmSummary
  active: boolean
  // The rows as the list shows them, for a drop.
  shown?: () => DmSections<number>
}) {
  const acct = useAccount()
  const placeDm = useStore(s => s.placeDm)
  const { id } = dm
  return (
    <ConversationRow
      place={HostedDm.open(acct, id)}
      look="line"
      active={active}
      data={{ 'data-dm': String(id) }}
      drag={{
        group: 'dm:' + acct.renderKey,
        key: String(id),
        onDrop: ({ zone, index }) =>
          placeDm(id, zone === 'pinned' ? 'pinned' : 'recent', index, shown?.()),
      }}
    />
  )
}

// The P2P conversations under the instance's DMs, behind a dashed divider and outside their
// scroll, so loading more DMs never moves them. A conversation opens beside this list; message
// requests open the P2P home on its contacts.
function P2pDms({ peer, label }: { peer?: SwitcherRow; label?: string } = {}) {
  const owner = useAccount()
  const identity = useP2pApp()
  const p2p = identity?.p2p

  const account = useP2p(s => s.account)
  const enabled = useP2p(s => s.enabled)
  const contacts = useP2p(s => s.contacts)
  const open = useP2p(s => (s.home && s.dmList ? (s.chat?.peer ?? null) : null))
  const adds = useP2p(addsContacts)
  const running = account !== null && enabled
  const pending = requests(contacts).length
  if (!running && !peer) return null
  const selectIdentity = () => {
    if (!identity) return
    if (client.shown() !== owner) client.show(owner)
    owner.identities.show(identity)
  }
  return (
    <Stack
      data-p2p-dms
      aria-label="P2P direct messages"
      as="section"
      gap="none"
      look={label ? '' : 'max-h-9/20'}
      place="shrink-0"
    >
      <Surface pad="sm" inset="bar" tone="plain" radius="none" place="shrink-0">
        <Row gap="2xs" wrap>
          <span aria-hidden className="h-0 flex-1 border-t border-dashed border-tertiary/70" />
          <P2pBadge />
          {peer && (
            <Row gap="none" place="grow basis-16">
              <LinkButton
                title="Switch to this identity"
                onClick={() =>
                  void switchActor(peer, client.shown()).catch(e =>
                    owner.store.getState().setError(String(e))
                  )
                }
                tone="inherit"
              >
                <Name of={accountLabel(label ?? '')} fit look="truncate text-xs" />
              </LinkButton>
            </Row>
          )}
          <span aria-hidden className="h-0 flex-1 border-t border-dashed border-tertiary/70" />
          {adds && (
            <IconButton
              icon={UserPlus}
              label="Add contact"
              size="sm"
              onClick={() => {
                selectIdentity()
                p2p?.openDialog({ kind: 'add' })
              }}
            />
          )}
        </Row>
      </Surface>
      {running && identity && (
        <PeerConversationList
          open={
            !label || (client.shown() === owner && owner.identities.viewed() === identity)
              ? open
              : null
          }
          where="dms"
          select={selectIdentity}
          edges={!peer}
        />
      )}
      {running && pending > 0 && (
        <SideRow
          data-p2p-requests
          title="Open message requests"
          onClick={() => {
            selectIdentity()
            p2p?.openRequests()
          }}
          tone="primary"
        >
          <Inbox size={16} aria-hidden className="shrink-0" />
          <span className="min-w-0 wrap-anywhere">Message requests ({pending})</span>
        </SideRow>
      )}
    </Stack>
  )
}

// `connecting`: the account is starting, so its conversations may not be loaded yet.
export function DmBlock({
  dmId,
  label,
  peers,
  accounts,
  connecting = false,
}: {
  dmId: number
  label?: string
  peers?: { row: SwitcherRow; label: string }[]
  accounts: AccountSession[]
  connecting?: boolean
}) {
  const acct = useAccount()
  const [collapsed, collapse] = useState(false)
  const foldedActivity = useMemo(() => railActivity(collapsed ? [acct] : []), [acct, collapsed])
  const [folded] = useSyncExternalStore(
    foldedActivity.subscribe,
    foldedActivity.snapshot,
    foldedActivity.snapshot
  )
  const [as, setAs] = useState(acct)

  const store = useStoreApi()
  // While a P2P conversation is open beside the list, no instance DM is the current one.
  const beside = useP2p(s => s.home && s.dmList)
  const dms = useStore(s => s.dms)
  const starting = useStore(s => connecting && s.me === null && !s.bootError)
  const layout = useStore(s => s.layout)
  const dmsMore = useStore(s => s.dmsMore)
  const dmsEdge = useStore(s => s.dmsEdge)
  const loadMoreDms = useStore(s => s.loadMoreDms)
  const ensureDms = useStore(s => s.ensureDms)
  const setDmList = useStore(s => s.setDmList)
  const dmDrag = useDrag(s => s.group) === 'dm:' + acct.renderKey
  const dragKey = useDrag(s => s.key)
  const dropZone = useDrag(s => s.zone)
  const reads = useStore(s => s.reads)
  const readsReady = useStore(s => s.readsReady)
  const unreadsCut = useStore(s => s.unreadsCut)
  useStore(s => s.notifyPrefs)
  const pings = useStore(badgePings)
  const unread = (scope: string) => scopeUnread(store.getState(), scope)
  const pingsOf = (scope: string) => scopePings(pings, scope)
  const [dmInput, setDmInput] = useState<string | null>(null)
  const newDmId = useId()
  const newDmButton = useRef<HTMLButtonElement>(null)
  const settled = useRef(false)
  const [pointerIn, setPointerIn] = useState(false)
  const [keyFocus, setKeyFocus] = useState(false)
  const prefs = dmListPrefs(layout)
  const { pinned, recent: order } = useMemo(() => dmSections(dms, layout), [dms, layout])
  const marked = (d: DmSummary) => unread(`d${d.id}`) || pingsOf(`d${d.id}`) > 0
  const unreadAll = prefs.unread && readsReady && unreadListed(reads, unreadsCut)
  const paging = dmsMore && !unreadAll
  const edge = paging ? dmsEdge : null
  const byId = new Map(order.map(d => [d.id, d]))
  const next = dmRows(order, prefs, marked, dmId, edge)
  const held = useHeldOrder(next, pointerIn || keyFocus, layout, new Set(byId.keys()))
  const rest = held.flatMap(id => byId.get(id) ?? [])
  const shownRef = useRef<DmSections<number>>({ pinned: [], recent: [] })
  shownRef.current = { pinned: pinned.map(d => d.id), recent: held }
  const shown = () => shownRef.current
  const wantUnread = prefs.unread || prefs.unreadTop
  const unreadKey = useStore(s => (wantUnread ? unreadDmIds(s.reads).join(',') : ''))
  const [looked, setLooked] = useState('')
  useEffect(() => {
    if (!unreadKey) return
    void ensureDms(unreadKey.split(',').map(Number))
      .catch(() => {})
      .then(() => setLooked(unreadKey))
  }, [unreadKey, ensureDms])
  const submitDm = async () => {
    const target = (dmInput ?? '').trim().toLowerCase()
    setDmInput(null)
    if (settled.current) return
    settled.current = true
    if (!target) return
    const result = routeName(
      target,
      as,
      accounts
        .filter(a => {
          const state = a.store.getState()
          return !state.guest && (state.me || a.credentialTarget)
        })
        .map(a => ({ account: a, host: a.conn.host, lastShown: client.accounts.lastShown(a) }))
    )
    if (!result.account) {
      client.shown().store.getState().setError(result.error)
      return
    }
    const owner = result.account
    const username = owner.store.getState().me?.username ?? owner.credentialTarget
    const origin = owner.conn.origin
    const switching = client.shown() !== owner
    if (switching) client.show(owner)
    if (!owner.store.getState().me) {
      await owner.store
        .getState()
        .bootstrap()
        .catch(() => {})
      if (
        client.shown() !== owner ||
        owner.conn.origin !== origin ||
        !username ||
        owner.store.getState().me?.username !== username
      )
        return
    }
    owner.identities.viewed()?.p2p.closeHome()
    void owner.store.getState().startDm(result.name, switching ? 'replace' : 'push')
  }
  const pinZone = dmDrag && pinned.length === 0
  const pinning = dmDrag && dropZone === 'pinned' && !pinned.some(d => String(d.id) === dragKey)
  const sorted = prefs.sort !== 'custom'
  const row = (dm: DmSummary) => (
    <DmRow key={dm.id} dm={dm} active={!beside && dmId === dm.id} shown={shown} />
  )
  const foldedUnread = folded && unreadTarget(folded.unread, folded.mentioned)
  const writing = !collapsed && dmInput !== null
  const cancel = () => {
    settled.current = true
    setDmInput(null)
    newDmButton.current?.focus()
  }
  const compose = (
    <IconButton
      ref={newDmButton}
      icon={writing ? X : Plus}
      label={writing ? 'Cancel new direct message' : 'New direct message'}
      size="sm"
      place="ml-auto"
      aria-expanded={writing}
      aria-controls={writing ? newDmId : undefined}
      // Keep the single-account input's blur-to-start from firing before Cancel.
      onPointerDown={e => {
        if (writing) e.preventDefault()
      }}
      onClick={() => {
        if (writing) return cancel()
        collapse(false)
        settled.current = false
        setAs(acct)
        setDmInput('')
      }}
    />
  )
  return (
    <>
      <Stack
        onPointerEnter={() => setPointerIn(true)}
        onPointerLeave={() => setPointerIn(false)}
        onFocus={e => setKeyFocus(e.target.matches(':focus-visible'))}
        onBlur={e => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setKeyFocus(false)
        }}
        gap="none"
        place="min-h-0 flex-1"
      >
        <UnreadEdges enabled={!peers}>
          <div
            data-dm-scroll
            data-contained-drop={label ? '' : undefined}
            ref={dragScope}
            className={
              peers ? 'flex min-h-0 flex-col' : 'flex min-h-0 flex-col overflow-y-auto scroll-pt-16'
            }
          >
            {!peers && <FriendsEntry />}
            {label && (
              <Surface pad="sm" inset="line" tone="plain" radius="none">
                <Row gap="none" wrap>
                  <Row as="h2" gap="none" place="grow basis-24">
                    <SideRow
                      data-pane-toggle=""
                      data-unread-target={foldedUnread}
                      title={collapsed ? 'Show conversations' : 'Hide conversations'}
                      onClick={() => collapse(!collapsed)}
                      tone="section"
                      open={!collapsed}
                    >
                      <ChevronDown
                        size={14}
                        aria-hidden
                        {...look('expand')}
                        className={`vt-fold shrink-0 ${collapsed ? 'vt-shut -rotate-90' : ''}`}
                      />
                      <Name of={accountLabel(label)} fit look="truncate font-semibold" />
                      {folded && folded.pings > 0 ? (
                        <PingBadge count={folded.pings} className="ml-auto" />
                      ) : foldedUnread ? (
                        <span
                          role="img"
                          aria-label={
                            foldedUnread === 'mention' ? 'Unread mentions' : 'Unread messages'
                          }
                          className="ml-auto size-2 shrink-0 rounded-full bg-primary"
                        />
                      ) : null}
                    </SideRow>
                  </Row>
                  {compose}
                </Row>
              </Surface>
            )}
            {!collapsed && (
              <>
                {pinned.length > 0 && (
                  <NavigationList
                    as="section"
                    aria-label="Pinned conversations"
                    data-drop-zone="pinned"
                    data-drop-label="Pin"
                    look={`motion-safe:transition-colors ${pinning ? 'bg-primary-container/40' : ''}`}
                    place="shrink-0"
                  >
                    <Surface
                      pad="lg"
                      inset="line"
                      tone="low"
                      radius="none"
                      place={peers ? undefined : 'sticky top-0 z-raised'}
                    >
                      <Row as={label ? 'h3' : 'h2'} gap="xs" text="xs" look="font-semibold" wrap>
                        <Pin size={14} aria-hidden className="shrink-0 text-primary" />
                        Pinned
                        <span className="font-medium text-on-surface-variant tabular-nums">
                          {pinned.length}
                        </span>
                      </Row>
                    </Surface>
                    {pinned.map(row)}
                  </NavigationList>
                )}
                <div
                  data-drop-zone={pinZone ? 'pinned' : undefined}
                  data-drop-label={pinZone ? 'Pin' : undefined}
                  className={`shrink-0 bg-surface-container-low ${peers ? '' : 'sticky top-0 z-raised'}`}
                >
                  {pinZone ? (
                    <Surface pad="sm" inset="bar" tone="plain" radius="none">
                      <div
                        className={`flex min-h-8 items-center justify-center rounded-lg border-2 border-dashed text-xs font-medium motion-safe:transition-colors ${
                          dropZone === 'pinned'
                            ? 'border-primary bg-primary-container text-on-primary-container'
                            : 'border-outline text-on-surface-variant'
                        }`}
                      >
                        <Row as="span" gap="xs">
                          <Pin size={14} aria-hidden className="shrink-0" />
                          Drop here to pin
                        </Row>
                      </div>
                    </Surface>
                  ) : (
                    <Surface pad="lg" inset="line" tone="plain" radius="none">
                      <Row gap="3xs" wrap>
                        <Row
                          as={label ? 'h3' : 'h2'}
                          gap="none"
                          text="xs"
                          look="font-semibold wrap-anywhere"
                          place="grow basis-24"
                        >
                          Direct Messages
                        </Row>
                        <Row gap="3xs" place="ml-auto">
                          <DmListControl prefs={prefs} />
                          {!label && compose}
                        </Row>
                      </Row>
                    </Surface>
                  )}
                </div>
                {dmInput !== null && (
                  <Surface
                    id={newDmId}
                    role="group"
                    aria-label="New direct message"
                    pad="sm"
                    gap="xs"
                    tone="plain"
                    radius="none"
                    place="shrink-0"
                    onKeyDown={e => {
                      if (e.key !== 'Escape' || e.defaultPrevented || composing(e)) return
                      e.preventDefault()
                      e.stopPropagation()
                      cancel()
                    }}
                  >
                    {accounts.length > 1 && (
                      <Row as="label" gap="xs" text="xs" ink="muted">
                        As
                        <NameSelect
                          aria-label="As"
                          className={`${smallFieldCls} min-w-0 flex-1 text-on-surface`}
                          value={as.renderKey}
                          onChange={e =>
                            setAs(
                              accounts.find(a => a.renderKey === Number(e.target.value)) ?? acct
                            )
                          }
                        >
                          {accounts.map(a => (
                            <option key={a.renderKey} value={a.renderKey}>
                              {a.store.getState().me?.username ?? a.credentialTarget}@{a.conn.host}
                            </option>
                          ))}
                        </NameSelect>
                      </Row>
                    )}
                    <Row gap="none">
                      <NameInput
                        autoFocus
                        aria-label="Recipient"
                        autoCapitalize="none"
                        autoComplete="off"
                        spellCheck={false}
                        enterKeyHint="go"
                        value={dmInput}
                        onChange={e => setDmInput(e.target.value)}
                        onKeyDown={e => {
                          if (enterKey(e)) void submitDm()
                        }}
                        onBlur={e => {
                          if (accounts.length === 1 && e.relatedTarget !== newDmButton.current)
                            void submitDm()
                        }}
                        placeholder={accounts.length > 1 ? 'username or username@host' : 'username'}
                      />
                    </Row>
                    {accounts.length > 1 && (
                      <Button onClick={submitDm} place="self-start">
                        Start message
                      </Button>
                    )}
                  </Surface>
                )}
                <NavigationList
                  role="group"
                  aria-label="Direct messages"
                  data-drop-zone="recent"
                  data-drop-label="Unpin"
                  data-drop-sorted={sorted ? '' : undefined}
                  place="shrink-0"
                >
                  {rest.map(row)}
                  {rest.length === 0 &&
                    (starting ||
                      (filtersOn(prefs) > 0 && !paging && !!unreadKey && looked !== unreadKey)) && (
                      <Surface pad="sm" tone="plain" radius="none">
                        <DmListSkeleton seed={label ?? 'dms'} label="Loading direct messages" />
                      </Surface>
                    )}
                  {rest.length === 0 &&
                    filtersOn(prefs) > 0 &&
                    !paging &&
                    (!unreadKey || looked === unreadKey) && (
                      <Surface pad="lg" tone="plain" radius="none">
                        <Row
                          as="p"
                          data-dm-none
                          gap="sm"
                          align="baseline"
                          wrap
                          text="sm"
                          ink="muted"
                        >
                          <span>No conversations match</span>
                          <LinkButton onClick={() => setDmList(clearDmFilters(prefs))}>
                            Clear filters
                          </LinkButton>
                        </Row>
                      </Surface>
                    )}
                  {paging && <Sentinel key={dms.length} onVisible={loadMoreDms} />}
                </NavigationList>
              </>
            )}
          </div>
        </UnreadEdges>
        {!collapsed &&
          (peers ? (
            peers.map(peer => (
              <P2pProvider
                key={peer.row.local}
                identity={acct.identities.get(peer.row.local!) ?? null}
              >
                <P2pDms peer={peer.row} label={peer.label} />
              </P2pProvider>
            ))
          ) : (
            <P2pDms />
          ))}
      </Stack>
    </>
  )
}

function DmRows({ dmId }: { dmId: number }) {
  const acct = useAccount()
  const allowed = useAddingAllowed()
  const [source] = useState(createSwitcherSource)
  const rows = useSyncExternalStore(source.subscribe, source.getSnapshot, source.getSnapshot)
  const groups = dmBlocks(rows.groups, allowed ? undefined : ownInstance()?.origin, switcherSession)
  const accounts = groups.flatMap(g => g.owners.map(o => o.owner))
  const grouped =
    accounts.length > 1 ||
    groups.some(g => g.peers.length > 1 || g.peers.some(p => p.status === 'Paused'))
  const incoming = useSyncExternalStore(
    fn => {
      const off = accounts.map(a => a.counts.subscribe(fn))
      return () => off.forEach(stop => stop())
    },
    () => accounts.reduce((n, a) => n + a.counts.breakdown().incoming, 0),
    () => accounts.reduce((n, a) => n + a.store.getInitialState().friendCounts.incoming, 0)
  )
  return (
    <SidebarRows>
      {grouped && <FriendsEntry incomingTotal={accounts.length > 1 ? incoming : undefined} />}
      {grouped ? (
        <UnreadEdges fill>
          <div className="min-h-0 flex-1 overflow-y-auto">
            {groups.map(g => (
              <div key={g.origin}>
                {groups.length > 1 && (
                  <Surface pad="lg" inset="line" tone="plain" radius="none">
                    <Name
                      of={instanceName(g.name)}
                      as="h2"
                      fit
                      look="truncate text-sm font-semibold"
                    />
                  </Surface>
                )}
                {g.owners.map(({ row, owner }) => (
                  <section
                    key={JSON.stringify([owner.renderKey, row.username])}
                    data-dm-account={row.username}
                    data-dm-origin={g.origin}
                  >
                    <AccountProvider session={owner}>
                      <P2pProvider identity={owner.identities.viewed() ?? null}>
                        <DmBlock
                          dmId={owner === acct ? dmId : -1}
                          accounts={accounts}
                          connecting={row.status === 'Connecting'}
                          label={accounts.length > 1 ? row.username + ' · ' + g.name : undefined}
                          peers={g.peers
                            .filter(p => p.username === row.username)
                            .map(p => ({
                              row: p,
                              label: p.display + ' · ' + row.username + ' · ' + g.name,
                            }))}
                        />
                      </P2pProvider>
                    </AccountProvider>
                  </section>
                ))}
              </div>
            ))}
          </div>
        </UnreadEdges>
      ) : (
        <DmBlock dmId={dmId} accounts={[acct]} />
      )}
    </SidebarRows>
  )
}

function DmSidebar({ dmId }: { dmId: number }) {
  return (
    <aside aria-label="Direct messages" className={base}>
      <DmRows dmId={dmId} />
      <TrustChip />
      <VoiceDock />
    </aside>
  )
}

export function ChannelSidebar() {
  const acct = useAccount()

  const view = useStore(s => s.view)
  const servers = useStore(s => s.servers)
  useStore(s => s.reads)
  useStore(s => s.notifyPrefs)
  useStore(s => s.rtcTick)
  useStore(s => s.members)
  useStore(s => s.memberInfo)
  useStore(s => s.me)
  const voiceServer = view?.kind === 'channel' ? view.server : null
  acct.viewing.useViewing(s => s.revision)
  const voiceKey = useStore(s => {
    const channels = voiceServer ? s.servers[voiceServer]?.channels : undefined
    if (!channels || !voiceServer) return ''
    const names = channels
      .flatMap(c =>
        c.kind === 'voice'
          ? visibleVoiceUsers(acct, s.me?.username ?? null, voiceServer, c, s.voiceUsers[c.id])
          : []
      )
      .filter(u => !isGuestName(u))
    return [...new Set(names)].sort().join('\n')
  })
  useLoaded(
    useLooks(),
    useMemo(() => (voiceKey ? voiceKey.split('\n') : []), [voiceKey])
  )

  const place = useHostedServer(view?.kind === 'channel' ? view.server : null)
  const list = place ? featureAt(channelsFeature, place) : null
  const listed = list && !isUnsupported(list) ? list : null
  const listState = useLive(listed?.state ?? noChannels)
  useChannelKeys(listed)
  const onServer = view?.kind === 'channel' ? view.server : null
  const serverRail = useMemo(
    () =>
      onServer === null
        ? null
        : {
            current: onServer,
            order: () => railOrder(acct.store.getState()),
            open: (name: string) => void acct.store.getState().openServer(name),
          },
    [onServer, acct]
  )
  useServerKeys(serverRail)

  const dmBeside = useP2p(s => s.home && s.dmList && s.chat !== null)
  if (view?.kind === 'dm' || dmBeside)
    return <DmSidebar dmId={view?.kind === 'dm' ? view.dmId : -1} />

  if (!view) return null
  const detail = servers[view.server]
  if (!detail || !listed)
    return (
      <aside aria-label="Server channels" aria-busy="true" className={base}>
        <ChannelListSkeleton seed={view.server} header className="min-h-0 flex-1" />
      </aside>
    )
  return (
    <aside aria-label="Server channels" className={base}>
      <PlaceHeader channels={listed} />
      <SidebarRows>
        {place && <ServerEventsButton place={place} />}
        <ChannelList channels={listed} state={listState} categoryProps={categoryProps} />
      </SidebarRows>
      <TrustChip />
      <VoiceDock />
    </aside>
  )
}
