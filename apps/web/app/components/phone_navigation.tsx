'use client'

import { useSyncExternalStore, type KeyboardEvent, type MouseEvent } from 'react'
import { Bell, House, Phone, Settings, UserRound, UsersRound } from 'lucide-react'
import { accountHistoryState } from '../lib/client/account_paths'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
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
  ['home', 'Home', House],
  ['inbox', 'Inbox', Bell],
  ['you', 'You', UserRound],
] as const
type PhonePage = (typeof pages)[number][0]
const home = (): PhonePage => 'home'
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
  const read = () => {
    if (!client.ownsHistoryEntry(account)) return 'home'
    const state = window.history.state
    const owner = accountHistoryState(account, null)
    if (!state || !owner || state.acct !== owner.acct || state.rchatOrigin !== owner.rchatOrigin)
      return 'home'
    const phone = state.rchatPhone
    return phone?.local === local && (phone.page === 'inbox' || phone.page === 'you')
      ? (phone.page as PhonePage)
      : 'home'
  }
  const page = useSyncExternalStore(subscribe, read, home)
  const show = (next: PhonePage) => {
    if (!client.ownsHistoryEntry(account) || read() === next) return
    const state = accountHistoryState(account, window.history.state)
    if (!state || typeof state !== 'object') return
    window.history.pushState({ ...state, rchatPhone: { page: next, local } }, '')
    changes.dispatchEvent(new Event('change'))
  }
  const returnFromInbox = () => {
    if (read() === 'inbox') show('home')
  }
  return { page, show, returnFromInbox }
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
  page: PhonePage
  show: (page: PhonePage) => void
  id: string
}) {
  const count = useInboxCount()
  const call = useSyncExternalStore(
    client.calls.subscribe,
    client.calls.current,
    client.calls.current
  )
  const keys = (event: KeyboardEvent<HTMLElement>) => {
    const active = pages.findIndex(([key]) => key === page)
    const step = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0
    let index = (active + step + pages.length) % pages.length
    if (event.key === 'Home') index = 0
    else if (event.key === 'End') index = pages.length - 1
    else if (!step) return
    event.preventDefault()
    const key = pages[index][0]
    show(key)
    document.getElementById(`${id}-${key}`)?.focus()
  }
  return (
    <Surface
      as="nav"
      aria-label="Phone navigation"
      data-phone-nav
      tone="low"
      radius="none"
      border="top"
      pad="xs"
      safe="bottom"
      row
      gap="xs"
      place="order-last shrink-0 keyboard:hidden"
    >
      <Row role="tablist" aria-label="Phone pages" gap="xs" place="min-w-0 flex-1" onKeyDown={keys}>
        {pages.map(([key, label, Icon]) => (
          <Tab
            key={key}
            id={`${id}-${key}`}
            aria-controls={`${id}-panel-${key}`}
            selected={page === key}
            tabIndex={page === key ? 0 : -1}
            place="min-w-0 flex-1"
            onClick={() => show(key)}
          >
            <Stack as="span" gap="2xs" align="center">
              <span className="relative">
                <Icon size={18} aria-hidden />
                {key === 'inbox' && (
                  <PingBadge count={count} className="absolute -right-4 -top-1" />
                )}
              </span>
              {label}
            </Stack>
          </Tab>
        ))}
      </Row>
      {call && (
        <Button icon={Phone} aria-haspopup="dialog" onClick={() => client.calls.expand(call)}>
          Call
        </Button>
      )}
    </Surface>
  )
}

export function PhoneYou() {
  const { row } = useActiveSwitcherRow()
  const me = useStore(s => s.me)
  const open = useStore(s => s.openDialog)
  const setOffline = useStore(s => s.setAppearOffline)
  const profile = (
    <Row gap="md">
      {row && <ActorAvatar row={row} size={48} />}
      <Stack gap="2xs" align="start">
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
