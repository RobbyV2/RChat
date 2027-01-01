'use client'

import dynamic from 'next/dynamic'
import { pushSupported } from '../lib/platform/web_notifications'
import { FxLayer } from './fx/fx_layer'
import { SeasonGlyph } from './fx/season_glyph'
import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type FocusEvent,
  type KeyboardEvent,
} from 'react'
import {
  ArrowDownWideNarrow,
  AtSign,
  Bell,
  CheckCheck,
  ListFilter,
  Search,
  SlidersHorizontal,
  SquareCheck,
  X,
} from 'lucide-react'
import { totalInboxCount } from '../lib/client/account_counts'
import { useAccount, useStoreApi, useLiveSessions } from '../lib/client/react'
import {
  INSTANCE_INBOX,
  FOLLOWS_INBOX,
  KIND_FILTERS,
  DEFAULT_VIEW,
  refreshOnCount,
  type InboxView,
} from '../lib/inbox'
import { supportsFollows } from '../lib/follows'
import { classify, clearFilter, foldersOf, select, senderKey, type Box } from '../lib/inbox/mailbox'
import { defaults, ORDERS } from '../lib/inbox/prefs'
import { inboxLoads, type InboxLoads } from '../lib/inbox_list'
import { labelWith } from '../lib/names'
import { useLive } from '../lib/place/react'
import { allPings } from '../lib/selectors'
import { useStore } from '../lib/store'
import {
  FilterPicker,
  FilterSummary,
  FolderPicker,
  boxIcon,
  boxTitle,
  hasFilters,
} from './inbox/filters'
import { QueueButton, ReviewQueue } from './inbox/queue'
import { InboxRows } from './inbox/rows'
import { Rules } from './inbox/rules'
import { SelectionBar, useSelection } from './inbox/selection'
import { LocalText, SaveError } from './inbox/shared'
import { useMedia } from './context_menu'
import { Button, Chip, IconButton, Tab } from './controls'
import { Row, Stack, Surface } from './layout'
import { EmptyState } from './layout/panel_list'
import { Loaded, useLoad } from './loaded'
import { NameInput } from './name'
import { FailureNotice } from './notices'
import { InboxNotices } from './only_you'
import { policyOf } from '../lib/account_policy'
import { LettersPanel } from './letters/letters_panel'
import { LetterSources } from './letters/letter_sources'
import { lettersService } from '../lib/letters/remote'
import { sealedMail } from '../lib/letters/sealed_mail'
import { sendTo } from '../lib/asks'
import { PingBadge, pingLabel } from './ping_badge'
import { RemindersList } from './reminders'
import { ScheduledButton } from './scheduled'
import { RowsSkeleton } from './skeletons'
import { Sentinel, Sheet, useEscape, bareFieldCls } from './ui'
import { ViewActorTag } from './view_actor'

export { InboxAction } from './inbox/rows'

// Notifications that badge, from the store and from sources that count their own (P2P).
export const useInboxCount = () => {
  const { subscribeCounts, adapterCounts } = useAccount().inbox
  return useStore(allPings) + useSyncExternalStore(subscribeCounts, adapterCounts, adapterCounts)
}

export function useTotalInboxCount() {
  const sessions = useLiveSessions()
  const subscribe = useCallback(
    (listener: () => void) => {
      const remove = sessions.map(s => s.counts.subscribe(listener))
      return () => remove.forEach(off => off())
    },
    [sessions]
  )
  const count = useCallback(() => totalInboxCount(sessions), [sessions])
  return useSyncExternalStore(subscribe, count, count)
}

// Coalesce badge changes and live arrival hints, including arrivals that leave the badge
// unchanged. Never share the lifetime of a load with a different account or adapter.
function useInbox(view: InboxView, enabled = true): InboxLoads {
  const { inbox, mailbox, time, lifetime } = useAccount()
  const adapters = useSyncExternalStore(
    inbox.subscribeAdapters,
    inbox.inboxAdapters,
    inbox.inboxAdapters
  )
  const session = lifetime.sessionMark()
  const loads = useMemo(
    () =>
      inboxLoads(
        time,
        view.kind === 'following' || view.kind === 'events'
          ? adapters.filter(
              a => a.id === (view.kind === 'following' ? FOLLOWS_INBOX : INSTANCE_INBOX)
            )
          : adapters,
        view,
        () => lifetime.sessionMark() === session && inbox.inboxAdapters() === adapters
      ),
    [inbox, time, adapters, view, lifetime, session]
  )
  useEffect(() => (enabled ? loads.start() : undefined), [enabled, loads])
  const count = useStore(allPings)
  const prefs = useStore(s => s.notifyPrefs)
  const last = useRef({ loads, count, prefs })
  useEffect(
    () => (enabled ? mailbox.onArrival(loads.refresh) : undefined),
    [enabled, mailbox, loads]
  )
  useEffect(() => {
    const before = last.current
    last.current = { loads, count, prefs }
    if (!enabled || before.loads !== loads) return
    if (before.prefs !== prefs) {
      for (const a of adapters) loads.refresh(a.id)
    } else if (refreshOnCount(before.count, count, loads.markedUntil(), time.now())) {
      loads.refresh(INSTANCE_INBOX)
    }
  }, [enabled, count, loads, prefs, adapters, time])
  return loads
}

const privatePrefs = defaults()
function useLetters(inbox: InboxLoads) {
  const acct = useAccount()
  const { owner, prefs, error } = useLive(acct.mailbox)
  const streamer = useStore(s => s.streamer)
  const rows = useLive(inbox.entries)
  const revision = acct.viewing.useViewing(s => s.revision)
  const letters = useMemo(
    () =>
      classify(
        rows,
        streamer ? privatePrefs : prefs,
        e => !streamer && inbox.adapterOf(e.adapter)?.canPreview?.(e) !== false
      ),
    [rows, inbox, prefs, streamer, revision]
  )
  return { letters, prefs: streamer ? privatePrefs : prefs, error, canEdit: !!owner && !streamer }
}

const TABS = ['Unread', 'All', 'Reminders', 'Letters'] as const
type InboxTab = (typeof TABS)[number]
type Tool = 'folders' | 'filter' | 'rules' | 'queue'
const ALL_VIEW = { ...DEFAULT_VIEW, unread: false }

// A browser can leave a partly visible choice at the edge when focus moves to it.
function revealChoice({ target }: FocusEvent<HTMLElement>) {
  if (target.matches(':focus-visible'))
    target.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
}

interface PanelProps {
  onClose?: (jumped: boolean) => void
  afterJump?: () => void
}

export function InboxPanel(props: PanelProps) {
  const account = useAccount()
  const { owner } = useLive(account.mailbox)
  const streamer = useStore(s => s.streamer)
  return (
    <Panel
      key={JSON.stringify([account.renderKey, account.conn.origin, owner, streamer])}
      {...props}
    />
  )
}

function Empty({
  line,
  clear,
  contained,
}: {
  line: string
  clear?: () => void
  contained?: boolean
}) {
  return (
    <FxLayer area="caught_up" place={null} empty>
      <EmptyState
        icon={AtSign}
        contained={contained}
        actions={
          <>
            <SeasonGlyph />
            {clear && <Button onClick={clear}>Clear filters</Button>}
          </>
        }
      >
        {line}
      </EmptyState>
    </FxLayer>
  )
}

function Panel({ onClose, afterJump }: PanelProps) {
  const account = useAccount()
  const { mailbox } = account
  const username = useStore(s => s.me?.username ?? '')
  const [tab, setTab] = useState<InboxTab>('Unread')
  const [box, setBox] = useState<Box>('inbox')
  const [tool, setTool] = useState<Tool | null>(null)
  const [filter, setFilter] = useState(clearFilter)
  const search = useRef<HTMLInputElement>(null)
  const unread = tab === 'Unread'
  const reminders = tab === 'Reminders'
  const lettersTab = tab === 'Letters'
  const lettersOff = useStore(s => policyOf(s)?.values.letters === false)
  const followsAvailable = useStore(supportsFollows)
  const { follows } = account.inbox
  const followCount = useSyncExternalStore(follows.subscribe, follows.unread, follows.unread)
  const kind = filter.kind === 'following' || filter.kind === 'events' ? filter.kind : null
  const view = useMemo(() => {
    const base = unread ? DEFAULT_VIEW : ALL_VIEW
    return kind ? { ...base, kind } : base
  }, [kind, unread])
  const inbox = useInbox(view, !reminders && !lettersTab)
  const lettersRemote = useMemo(
    () => lettersService(request => sendTo(account, request), sealedMail(account, username)),
    [account, username]
  )
  const list = useLoad(inbox.list)
  const marking = useLive(inbox.marking)
  const markFailed = useLive(inbox.markFailed)
  const { letters, prefs, canEdit, error } = useLetters(inbox)
  const custom = useMemo(() => foldersOf(prefs), [prefs])
  const visible = useMemo(() => letters.filter(l => l.facts).map(l => l.entry), [letters])
  const selected = box.startsWith('folder:') && !custom.some(f => f === box) ? 'inbox' : box
  const shown = useMemo(
    () => select(letters, selected, filter, prefs.order),
    [letters, selected, filter, prefs.order]
  )
  const selection = useSelection(
    shown,
    inbox,
    canEdit && !lettersTab && !reminders,
    custom,
    JSON.stringify([tab, selected, filter, prefs.order]),
    marking
  )
  const selectButton = useRef<HTMLButtonElement>(null)
  const wasSelecting = useRef(false)
  const selecting = !!selection.active
  useEffect(() => {
    if (wasSelecting.current && !selecting && document.activeElement === document.body)
      selectButton.current?.focus()
    wasSelecting.current = selecting
  }, [selecting])
  const filtered = hasFilters(filter) || !!filter.search.trim()
  const markable = shown.filter(l => kind === 'following' || l.entry.adapter !== FOLLOWS_INBOX)
  const localFilter = kind ? { ...filter, kind: null } : filter
  const complete =
    !hasFilters(localFilter) &&
    !filter.search.trim() &&
    ((selected === 'all' && !prefs.marks.some(mark => mark.folder === 'trash')) ||
      (selected === 'inbox' &&
        !prefs.antispam &&
        !prefs.rules.some(r => r.enabled) &&
        !prefs.marks.some(m => m.folder)))
  const allRead = complete && inbox.canMarkAll()
  const closeTool = () => setTool(null)
  const jump = () => {
    closeTool()
    afterJump?.()
    onClose?.(true)
  }
  const reset = () => setFilter(clearFilter())
  const ids = useId()
  const panelId = ids + '-list'
  const tabId = (name: InboxTab) => ids + '-' + name
  const choose = (next: InboxTab) => {
    selection.close()
    setTab(next)
    if (next !== 'Reminders') setBox(next === 'Unread' ? 'inbox' : 'all')
  }
  const navigate = (e: KeyboardEvent) => {
    const index = TABS.indexOf(tab)
    const next =
      e.key === 'ArrowLeft'
        ? TABS[(index + TABS.length - 1) % TABS.length]
        : e.key === 'ArrowRight'
          ? TABS[(index + 1) % TABS.length]
          : e.key === 'Home'
            ? TABS[0]
            : e.key === 'End'
              ? TABS[TABS.length - 1]
              : null
    if (!next) return
    e.preventDefault()
    choose(next)
    document.getElementById(tabId(next))?.focus()
  }
  return (
    <Stack
      gap="none"
      place="relative h-full min-h-0 w-full overflow-y-auto overscroll-contain"
      onKeyDown={e => {
        if (
          e.key !== 'Escape' ||
          e.nativeEvent.isComposing ||
          !selecting ||
          tool ||
          e.defaultPrevented ||
          !e.currentTarget.contains(e.target as Node)
        )
          return
        e.preventDefault()
        e.stopPropagation()
        selection.close()
      }}
    >
      <Surface
        as="header"
        tone="plain"
        radius="none"
        pad="md"
        inset="line"
        gap="2xs"
        place="shrink-0"
      >
        <Row gap="xs" wrap>
          <Row gap="xs">
            <span className="font-medium">Inbox</span>
            <ViewActorTag header />
          </Row>
          <Row gap="none" wrap place="ml-auto max-w-full" data-icon-actions="">
            {canEdit && !lettersTab && (
              <>
                <IconButton
                  icon={ListFilter}
                  label="Inbox rules"
                  aria-haspopup="dialog"
                  onClick={() => setTool('rules')}
                />
                <QueueButton open={() => setTool('queue')} />
              </>
            )}
            {!lettersTab && <ScheduledButton />}
            {onClose && <IconButton icon={X} label="Close inbox" onClick={() => onClose(false)} />}
          </Row>
        </Row>
        <Row gap="2xs">
          <Row
            gap="3xs"
            role="tablist"
            aria-label="Inbox"
            onFocus={revealChoice}
            onKeyDown={navigate}
            place="flex-1 overflow-x-auto"
          >
            {TABS.map(name => (
              <Tab
                key={name}
                id={tabId(name)}
                place="shrink-0"
                selected={tab === name}
                aria-controls={panelId}
                tabIndex={tab === name ? 0 : -1}
                data-inbox-tab={tab === name ? 'active' : undefined}
                onClick={() => choose(name)}
              >
                {name}
              </Tab>
            ))}
          </Row>
          {!reminders && !lettersTab && !selection.active && (
            <Row gap="none" place="shrink-0">
              {canEdit && (
                <IconButton
                  ref={selectButton}
                  label="Select notifications"
                  icon={SquareCheck}
                  disabled={!selection.available}
                  onClick={selection.begin}
                />
              )}
              <IconButton
                icon={CheckCheck}
                label={allRead ? 'Mark all as read' : 'Mark shown as read'}
                disabled={
                  marking ||
                  !markable.some(
                    l =>
                      l.entry.unread &&
                      inbox.adapterOf(l.entry.adapter)?.canPreview?.(l.entry) !== false
                  )
                }
                onClick={() =>
                  allRead ? inbox.readAll() : inbox.readShown(markable.map(l => l.entry))
                }
              />
            </Row>
          )}
        </Row>
        {!reminders && !lettersTab && !selection.active && (
          <Row
            role="group"
            aria-label="Notification kinds"
            onFocus={revealChoice}
            gap="2xs"
            place="shrink-0 overflow-x-auto"
          >
            {KIND_FILTERS.filter(item => item.value !== 'following' || followsAvailable).map(
              item => (
                <Chip
                  key={item.value ?? 'all'}
                  place="shrink-0"
                  plain
                  on={filter.kind === item.value}
                  onClick={() => setFilter({ ...filter, kind: item.value })}
                >
                  {item.value === null ? 'All kinds' : item.label}
                  {item.value === 'following' && <PingBadge count={followCount} />}
                </Chip>
              )
            )}
          </Row>
        )}
      </Surface>
      {lettersTab ? (
        <Stack
          gap="none"
          id={panelId}
          role="tabpanel"
          aria-labelledby={tabId(tab)}
          place="min-h-24 min-w-0 flex-1"
        >
          <LetterSources>
            {lettersOff ? (
              <EmptyState>Letters are turned off for your account.</EmptyState>
            ) : (
              <LettersPanel
                service={lettersRemote}
                account={username}
                home={account.conn.origin}
                storage={account.handoff}
              />
            )}
          </LetterSources>
        </Stack>
      ) : (
        <>
          {markFailed && !reminders && (
            <Surface tone="plain" radius="none" pad="md" inset="bar">
              <span role="alert" className="text-sm text-error">
                Some notifications couldn’t be marked as read.
              </span>
            </Surface>
          )}
          <SelectionBar selection={selection} error={error} />
          {selection.dialog}
          {!reminders && canEdit && !selection.active && (
            <Surface
              tone="plain"
              radius="none"
              border="bottom"
              pad="md"
              inset="bar"
              gap="xs"
              place="shrink-0"
            >
              <Surface
                row
                gap="xs"
                tone="high"
                radius="lg"
                pad="sm"
                inset="bar"
                look="focus-within:edge-primary"
              >
                <Search size={16} className="shrink-0 text-on-surface-variant" aria-hidden />
                <NameInput
                  ref={search}
                  className={bareFieldCls}
                  type="search"
                  autoComplete="off"
                  spellCheck={false}
                  aria-label="Search loaded notifications"
                  placeholder="Search inbox"
                  value={filter.search}
                  maxLength={256}
                  onChange={e => setFilter({ ...filter, search: e.target.value })}
                />
                {filtered && (
                  <IconButton
                    label="Clear filters"
                    icon={X}
                    size="sm"
                    onClick={() => {
                      reset()
                      search.current?.focus()
                    }}
                  />
                )}
                <IconButton
                  label="Filter and sort"
                  icon={SlidersHorizontal}
                  size="sm"
                  pressed={hasFilters(filter)}
                  tone={hasFilters(filter) ? 'primary' : 'plain'}
                  aria-haspopup="dialog"
                  onClick={() => setTool('filter')}
                />
              </Surface>
              <Row gap="2xs" justify="between" wrap>
                <Button
                  icon={boxIcon(selected)}
                  place="min-w-0 max-w-full"
                  aria-haspopup="dialog"
                  label="Choose folder"
                  onClick={() => setTool('folders')}
                >
                  <span className="truncate">
                    <LocalText>{boxTitle(selected)}</LocalText>
                  </span>
                </Button>
                <span className="text-xs text-on-surface-variant" role="status">
                  {shown.length}
                  <span className="sr-only"> notifications shown</span>
                </span>
                <Button
                  icon={ArrowDownWideNarrow}
                  place="max-w-full shrink-0"
                  aria-haspopup="dialog"
                  onClick={() => setTool('filter')}
                >
                  {ORDERS[prefs.order]}
                </Button>
              </Row>
              {hasFilters(filter) && <FilterSummary filter={filter} entries={visible} />}
              {error && <SaveError />}
            </Surface>
          )}
          <Surface
            id={panelId}
            role="tabpanel"
            aria-labelledby={tabId(tab)}
            tone="plain"
            radius="none"
            pad="none"
            place="min-h-24 flex-1 overflow-y-auto"
          >
            {!reminders && !kind && <InboxNotices onOpen={jump} />}
            {reminders ? (
              <RemindersList />
            ) : (
              <Loaded
                load={list}
                what="notifications"
                empty={<Empty line={unread ? "You're all caught up." : 'No notifications yet.'} />}
              >
                {found => (
                  <>
                    <InboxRows
                      inbox={inbox}
                      letters={letters}
                      shown={shown}
                      selection={selection.tools}
                      from={entry => {
                        selection.close()
                        setFilter({ ...clearFilter(), sender: senderKey(entry) })
                      }}
                      label={unread ? 'Unread notifications' : 'All notifications'}
                      onOpen={entry => {
                        const opened = inbox.open(entry, onClose)
                        if (afterJump) void Promise.resolve(opened).then(afterJump)
                      }}
                      empty={
                        <Empty
                          line={
                            filtered
                              ? 'No matches in the loaded notifications.'
                              : 'No loaded notifications in this folder.'
                          }
                          clear={filtered ? reset : undefined}
                        />
                      }
                    />
                    {found.failure !== null && (
                      <FailureNotice
                        error={found.failure}
                        lead="Could not load all notifications."
                        retry={inbox.retry}
                      />
                    )}
                    {found.loadingMore ? (
                      <RowsSkeleton rows={1} label="Loading older notifications" />
                    ) : (
                      found.canPage &&
                      (found.failure === null &&
                      !selection.active &&
                      shown.length > 0 &&
                      complete &&
                      prefs.order === 'recent' ? (
                        <Sentinel key={found.entries.length} onVisible={inbox.loadMore} />
                      ) : (
                        <Button onClick={inbox.loadMore}>Load older notifications</Button>
                      ))
                    )}
                  </>
                )}
              </Loaded>
            )}
          </Surface>
          {canEdit && tool === 'folders' && (
            <FolderPicker
              custom={custom}
              letters={letters}
              selected={selected}
              pick={setBox}
              close={closeTool}
            />
          )}
          {canEdit && tool === 'filter' && (
            <FilterPicker
              filter={filter}
              sort={prefs.order}
              entries={visible}
              close={closeTool}
              apply={(next, order) => {
                setFilter(next)
                if (order !== prefs.order) mailbox.setOrder(order)
              }}
            />
          )}
          {canEdit && tool === 'rules' && <Rules letters={letters} close={closeTool} />}
          {canEdit && tool === 'queue' && <ReviewQueue close={closeTool} jump={jump} />}
        </>
      )}
    </Stack>
  )
}

const PushOffer = dynamic(() => import('./push_device').then(m => m.PushOffer), { ssr: false })

// Home uses the same local inbox as the full panel.
export function InboxPreview({ max = 5, beforeOpen }: { max?: number; beforeOpen?: () => void }) {
  const push = useStore(s => !!s.me && !s.guest && !!s.instance?.features?.web_push)
  const inbox = useInbox(DEFAULT_VIEW)
  const list = useLoad(inbox.list)
  const setOpen = useStore(s => s.setInboxOpen)
  const { letters, prefs, canEdit, error } = useLetters(inbox)
  const shown = useMemo(
    () => select(letters, 'inbox', clearFilter(), prefs.order).slice(0, max),
    [letters, prefs.order, max]
  )
  const custom = useMemo(() => foldersOf(prefs), [prefs])
  const selection = useSelection(
    shown,
    inbox,
    canEdit,
    custom,
    JSON.stringify([useAccount().renderKey, canEdit, prefs.order]),
    useLive(inbox.marking)
  )
  return (
    <Stack gap="none">
      <SelectionBar selection={selection} error={false} />
      {selection.dialog}
      <Loaded
        load={list}
        what="notifications"
        skeleton={<RowsSkeleton rows={2} label="Loading notifications" />}
        empty={<Empty contained line="You're all caught up." />}
      >
        {found => (
          <>
            <InboxRows
              selection={selection.tools}
              inbox={inbox}
              letters={letters}
              shown={shown}
              label="Unread notifications"
              contained
              onOpen={entry => {
                beforeOpen?.()
                void inbox.open(entry)
              }}
              empty={<Empty contained line="Your recent notifications are filed." />}
            />
            {found.failure !== null && (
              <FailureNotice
                error={found.failure}
                lead="Could not load all notifications."
                retry={inbox.retry}
              />
            )}
          </>
        )}
      </Loaded>
      {error && <SaveError />}
      <Row gap="xs" wrap>
        <Button
          onClick={() => {
            beforeOpen?.()
            setOpen(true)
          }}
        >
          Open inbox
        </Button>
        {push && pushSupported() && <PushOffer />}
      </Row>
    </Stack>
  )
}

// The bell: opens the inbox. Its badge is the same count as the tab title.
export function InboxButton() {
  const count = useInboxCount()
  const open = useStore(s => s.inboxOpen)
  const setOpen = useStore(s => s.setInboxOpen)
  const label = count ? labelWith`Inbox, ${pingLabel(count)}` : 'Inbox'
  return (
    <IconButton
      icon={Bell}
      label={label}
      aria-expanded={open}
      aria-haspopup="dialog"
      data-inbox-button
      onClick={() => setOpen(!open)}
    >
      <PingBadge count={count} className="absolute -top-1 -right-1.5 border-2 border-surface" />
    </IconButton>
  )
}

const SHEET = '(max-width: 767px)'

const FOCUSABLE =
  ':is(button, input, textarea, select, [href], [tabindex]):not([disabled], [tabindex="-1"])'

const focusBell = () => {
  const bells = Array.from(document.querySelectorAll<HTMLElement>('[data-inbox-button]'))
  bells.find(b => b.offsetParent !== null)?.focus()
}

// The inbox as a popover under the top bar on desktop and a bottom sheet on mobile. Focus moves
// to the active tab on open and back to the bell when it is closed (not after a jump). The sheet
// is modal and keeps Tab inside; the popover closes on a press outside without swallowing it.
export function InboxHost() {
  const open = useStore(s => s.inboxOpen)
  const setOpen = useStore(s => s.setInboxOpen)
  const store = useStoreApi()
  const sheet = useMedia(SHEET)
  const ref = useRef<HTMLDivElement>(null)
  const close = useCallback(
    (jumped = false) => {
      setOpen(false)
      if (!jumped) focusBell()
    },
    [setOpen]
  )
  useEscape(() => {
    if (store.getState().inboxOpen) close()
  }, 'dialog')

  useEffect(() => {
    if (!open) return
    ref.current?.querySelector<HTMLElement>('[data-inbox-tab="active"]')?.focus()
  }, [open])

  useEffect(() => {
    if (!open || sheet) return
    const onDown = (e: PointerEvent) => {
      const t = e.target
      if (!(t instanceof Element)) return
      const s = store.getState()
      if (s.confirm || s.contextMenu || s.profile) return
      if (
        ref.current?.contains(t) ||
        t.closest('[data-inbox-button], [aria-modal="true"], [data-popover]')
      )
        return
      setOpen(false)
    }
    document.addEventListener('pointerdown', onDown, true)
    return () => document.removeEventListener('pointerdown', onDown, true)
  }, [open, sheet, setOpen, store])

  if (!open) return null

  const trap = (e: KeyboardEvent<HTMLDivElement>) => {
    if (!sheet || e.key !== 'Tab' || !ref.current) return
    const all = Array.from(ref.current.querySelectorAll<HTMLElement>(FOCUSABLE))
    const first = all[0]
    const last = all[all.length - 1]
    if (!first || !last) return
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault()
      last.focus()
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault()
      first.focus()
    }
  }

  return (
    <Sheet
      sheet={sheet}
      float={{ place: 'header-end', backdrop: 'none' }}
      height="tall"
      surface="low"
      aria-label="Inbox"
      onClose={() => close()}
      ref={ref}
      onKeyDown={trap}
    >
      <InboxPanel onClose={close} />
    </Sheet>
  )
}
