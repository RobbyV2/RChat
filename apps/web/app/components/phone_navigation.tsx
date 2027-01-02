'use client'

import { useSyncExternalStore, type MouseEvent } from 'react'
import {
  Bell,
  House,
  Mail,
  Newspaper,
  Phone,
  Settings,
  Smartphone,
  UserRound,
  UsersRound,
} from 'lucide-react'
import { accountHistoryState } from '../lib/client/account_paths'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import { feedAvailable, selectedHomePage } from '../lib/feed_navigation'
import { canOpenLetters, openLetters, useLettersUnread } from '../lib/letters/navigation'
import { accountLabel } from '../lib/names'
import { time } from '../lib/platform/time'
import { useStore } from '../lib/store'
import { ActorAvatar } from './account_tag'
import { useActiveSwitcherRow } from './account_switcher'
import { Button, ListRow, Tab } from './controls'
import { useInboxCount } from './inbox'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { PingBadge } from './ping_badge'
import { ProfileButton } from './profile_card'
import { SettingSwitch } from './settings_fields'

const pages = [
  ['home', 'Home', House, 18],
  ['letters', 'Letters', Mail, 18],
  ['feed', 'Feed', Newspaper, 16],
  ['inbox', 'Inbox', Bell, 18],
  ['you', 'You', UserRound, 20],
] as const
type PhoneTab = (typeof pages)[number][0]
type PhonePage = Exclude<PhoneTab, 'letters' | 'feed'>
const panelOf = (tab: PhoneTab): PhonePage => (tab === 'letters' || tab === 'feed' ? 'home' : tab)
const changes = new EventTarget()
const subscribe = (notify: () => void) => {
  window.addEventListener('popstate', notify)
  changes.addEventListener('change', notify)
  return () => {
    window.removeEventListener('popstate', notify)
    changes.removeEventListener('change', notify)
  }
}

// The page is part of this account's history entry. The underlying chat keeps its own address,
// scroll position and draft, including in a P2P room with no public address.
export function usePhonePage(local: string | null) {
  const account = useAccount()
  const read = (): { page: PhonePage } | null => {
    if (!client.ownsHistoryEntry(account)) return null
    const state = window.history.state
    const owner = accountHistoryState(account, null)
    if (!state || !owner || state.acct !== owner.acct || state.rchatOrigin !== owner.rchatOrigin)
      return null
    const phone = state.rchatPhone
    return phone?.local === local && (phone.page === 'inbox' || phone.page === 'you') ? phone : null
  }
  const panel = useSyncExternalStore(subscribe, read, () => null)
  const page = panel?.page ?? 'home'
  const showPanel = (next: PhonePage) => {
    if (!client.ownsHistoryEntry(account) || (read()?.page ?? 'home') === next) return
    const state = accountHistoryState(account, window.history.state)
    if (!state || typeof state !== 'object') return
    window.history.pushState({ ...state, rchatPhone: { page: next, local } }, '')
    changes.dispatchEvent(new Event('change'))
  }
  const returnFromInbox = () => {
    // Back may have restored Inbox while the message was loading. Only the
    // original history state can dismiss its panel after a jump in the same chat.
    if (panel?.page === 'inbox' && read() === panel) showPanel('home')
  }
  // Letters and Feed are full destinations in the Home panel. Inbox and You
  // cover that panel without replacing its address or the selected peer.
  const selected = useStore(selectedHomePage)
  const homeTab: PhoneTab =
    local === null && (selected === 'letters' || selected === 'feed') ? selected : 'home'
  const tab = page === 'home' ? homeTab : page
  const show = (next: PhoneTab) => {
    if (next === tab || !client.ownsHistoryEntry(account)) return
    const s = account.store.getState()
    if ((next === 'letters' && !canOpenLetters(s)) || (next === 'feed' && !feedAvailable(s))) return
    if (next === 'letters') openLetters(account)
    else if (next === 'feed') s.goHome('feed')
    else if (next === 'home' && homeTab !== 'home') s.goHome()
    // A route change may already have left the Inbox or You entry.
    showPanel(panelOf(next))
  }
  return { page, tab, homeTab, show, returnFromInbox }
}

// A blur can restore the navigation and move the entire chat between pressing a control and
// releasing it. Let the browser focus its target normally, and keep the layout through the click.
export function holdComposerLayout(event: MouseEvent<HTMLElement>) {
  const shell = event.currentTarget
  const field = document.activeElement
  if (
    event.button !== 0 ||
    field === event.target ||
    !field?.matches('[data-composer]') ||
    !shell.contains(field) ||
    shell.hasAttribute('data-composer-press')
  )
    return
  shell.setAttribute('data-composer-press', '')
  const gesture = new AbortController()
  const release = () => {
    if (gesture.signal.aborted) return
    gesture.abort()
    shell.removeAttribute('data-composer-press')
  }
  const options = { capture: true, once: true, signal: gesture.signal }
  window.addEventListener('click', release, options)
  window.addEventListener('pointercancel', release, options)
  window.addEventListener('blur', release, { once: true, signal: gesture.signal })
  // Releasing outside the target or ending a long press need not produce a click.
  window.addEventListener('pointerup', () => time().frame(release), options)
  window.addEventListener('mouseup', () => time().frame(release), options)
}

export function PhoneNavigation({
  page,
  show,
  id,
}: {
  page: PhoneTab
  show: (page: PhoneTab) => void
  id: string
}) {
  const count = useInboxCount()
  const showFeed = useStore(feedAvailable)
  const showLetters = useStore(canOpenLetters)
  const unread = useLettersUnread()
  const call = useSyncExternalStore(
    client.calls.subscribe,
    client.calls.current,
    client.calls.current
  )
  return (
    <Surface
      as="nav"
      aria-label="Phone navigation"
      data-phone-nav
      tone="low"
      radius="none"
      border="top"
      pad="none"
      safe="bottom"
      look="@container/phone-nav"
      place="order-last shrink-0 keyboard:hidden"
    >
      <Row gap="none">
        <Row
          role="tablist"
          aria-label="Phone pages"
          gap="none"
          look="@container/phone-tabs"
          place="flex-1 overflow-x-auto"
        >
          {pages.map(([key, label, Icon, size]) => {
            if ((key === 'letters' && !showLetters) || (key === 'feed' && !showFeed)) return null
            const badge = key === 'letters' ? unread : key === 'inbox' ? count : 0
            return (
              <Tab
                key={key}
                id={`${id}-${key}`}
                aria-controls={`${id}-panel-${panelOf(key)}`}
                selected={page === key}
                place="min-w-0 flex-1"
                onClick={() => show(key)}
              >
                <Stack as="span" gap="none" align="center" text="xs">
                  <span
                    data-phone-glyph={key}
                    data-wide-count={badge > 9 || undefined}
                    aria-hidden={key === 'letters' || undefined}
                  >
                    <Icon size={size} aria-hidden />
                    <PingBadge count={badge} className="absolute" />
                  </span>
                  <span className="max-w-full truncate leading-tight @max-[17rem]/phone-tabs:sr-only">
                    {label}
                  </span>
                  {key === 'letters' && unread > 0 && (
                    <span className="sr-only">, {unread} unread</span>
                  )}
                </Stack>
              </Tab>
            )
          })}
        </Row>
        {call && (
          <Button
            icon={Phone}
            aria-haspopup="dialog"
            place="shrink-0"
            onClick={() => client.calls.expand(call)}
          >
            <span className="@max-[22rem]/phone-nav:sr-only">Call</span>
          </Button>
        )}
      </Row>
    </Surface>
  )
}

export function PhoneYou() {
  const { row } = useActiveSwitcherRow()
  const me = useStore(s => s.me)
  const open = useStore(s => s.openDialog)
  const setOffline = useStore(s => s.setAppearOffline)
  const profile = (
    <Row gap="md" look="app-target">
      {row && <ActorAvatar row={row} size={48} />}
      <Stack gap="2xs" align="start" look="wrap-anywhere">
        <Name of={accountLabel(row?.display || me?.display_name || 'Guest')} look="font-semibold" />
        {row && <span className="text-sm text-on-surface-variant">{row.status}</span>}
      </Stack>
    </Row>
  )
  return (
    <Surface as="main" tone="plain" radius="none" pad="lg" gap="lg" place="h-full overflow-y-auto">
      <h1 className="text-xl font-semibold">You</h1>
      <Surface tone="low" pad="lg" gap="md">
        {row?.local ? (
          <ListRow
            label={profile}
            name="P2P identity settings"
            chevron
            onClick={() => open({ kind: 'settings', section: 'p2p' })}
          />
        ) : me ? (
          <ProfileButton user={me} server={null} label="Your profile" place="self-start">
            {profile}
          </ProfileButton>
        ) : (
          profile
        )}
        {me && !row?.local && (
          <SettingSwitch
            label="Appear offline"
            value={me.appear_offline}
            onChange={value => void setOffline(value)}
          />
        )}
      </Surface>
      <Surface tone="low" pad="xs">
        <ListRow
          label="Move to another device"
          icon={Smartphone}
          chevron
          onClick={() => open({ kind: 'move', role: me ? 'old' : undefined })}
        />
        <ListRow
          label="Accounts"
          icon={UsersRound}
          chevron
          onClick={() => open({ kind: 'account_switcher' })}
        />
        <ListRow
          label="Settings"
          icon={Settings}
          chevron
          onClick={() => open({ kind: 'settings' })}
        />
      </Surface>
    </Surface>
  )
}
