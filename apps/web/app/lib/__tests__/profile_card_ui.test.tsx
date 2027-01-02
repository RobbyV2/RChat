import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FullProfile, ProfileCard } from '../../components/profile_card'
import { MemberRoles } from '../../components/profile_card/membership'
import { ProfileHero } from '../../components/profile_hero'
import {
  ProfileMessage,
  ProfileModeration,
  ProfileShortcuts,
} from '../../components/profile_actions'
import { AccountProvider } from '../client/react'
import { CARD_MARGIN, placeAnchored } from '../floating'
import { unnamed } from '../names'
import { shownUser } from '../people'
import { profileKey, rememberProfile } from '../profile'
import { Secret } from '../secret'
import type { RChatState } from '../store_types'
import { me, role, summary, user } from './fixtures'
import { nestedInteractive } from './nesting'
import { testAccount } from './test_account'

const person = user('bob', { display_name: 'Bobby' })
const bio = 'Building a telescope.'
const noAction = () => {}

function fixture({
  target = person,
  guest = false,
  cached = true,
  switches = {},
  instance,
  state,
}: {
  target?: typeof person
  guest?: boolean
  cached?: boolean
  switches?: Record<string, boolean>
  instance?: string
  state?: Partial<RChatState>
} = {}) {
  const account = testAccount('alice')
  const { store } = account
  const settings = {
    ...store.getState().settings,
    guests_enabled: true,
    profile_posts: true,
    public_posts: true,
    guest_posts: true,
    ...switches,
  }
  const view = {
    profile: { user: target, server: null, x: 300, y: 500, instance },
    settings,
    settingsLoaded: true,
    guest,
    me: guest ? null : store.getState().me,
    ...state,
  }
  Object.assign(store.getInitialState(), view)
  store.setState(view)
  if (cached) {
    const mark = account.lifetime.sessionMark()
    rememberProfile(
      profileKey(target.username, null),
      {
        user: target,
        created_at: 1,
        bio,
        banner_color: '#123456',
        server_banner: null,
        server_bio: null,
        member: null,
      },
      mark,
      mark
    )
  }
  return account
}

function card(options?: Parameters<typeof fixture>[0]) {
  return renderToStaticMarkup(
    <AccountProvider session={fixture(options)}>
      <ProfileCard />
    </AccountProvider>
  )
}

test('the popover has a single named identity, a readable ID and a touch path to the conversation', () => {
  const html = card()
  expect(html.match(/data-profile-identity=/g)).toHaveLength(1)
  expect(html).toContain('role="dialog"')
  const heading = html.match(/aria-labelledby="([^"]+)"/)?.[1]
  expect(html).toContain(`<h2 id="${heading}"`)
  expect(html).toContain('background:#123456')
  expect(html).toContain('aria-label="View profile banner"')
  expect(html).toContain('aria-label="View profile picture"')
  expect(html).toContain('Bobby')
  expect(html).toContain('@bob')
  expect(html).toContain('aria-label="Copy User ID"')
  expect(html).toContain('aria-label="Close"')
  expect(html).toContain('View full profile')
  expect(html).toContain(bio)
  expect(html).toContain('line-clamp-3')
  expect(html).toContain('aria-label="Contact"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).not.toContain('aria-label="Send a direct message"')
  expect(html).toContain('Member since')
  expect(html).toContain('>Message<')
  expect(html.indexOf('>Message<')).toBeLessThan(html.indexOf('Member since'))
  expect(html).toContain('aria-label="Safety and moderation"')
  expect(html.indexOf('Member since')).toBeLessThan(html.indexOf('Safety and moderation'))
  expect(html).not.toContain('data-personal-note')
  expect(html).not.toContain('Moderation')
  expect(nestedInteractive(html)).toEqual([])
})

test('unavailable, blocked and streamer profiles never offer media previews', () => {
  for (const html of [
    card({ cached: false }),
    card({ state: { blocked: { bob: true } } }),
    card({ state: { streamer: true } }),
  ]) {
    expect(html).not.toContain('View profile picture')
    expect(html).not.toContain('View profile banner')
  }
})

test('a guest can only view eligible profile posts, with a visible profile and all site permissions', () => {
  const guest = card({ guest: true })
  expect(guest).toContain('>Posts<')
  for (const label of [
    'New post',
    'Edit profile',
    'Following',
    'Open direct message',
    'Block',
    'Moderation',
  ])
    expect(guest).not.toContain(label)
  for (const key of ['guests_enabled', 'guest_posts', 'profile_posts', 'public_posts'])
    expect(card({ guest: true, switches: { [key]: false } })).not.toContain('>Posts<')
  expect(card({ guest: true, cached: false })).not.toContain('>Posts<')
  expect(card({ guest: true, state: { settingsLoaded: false } })).not.toContain('>Posts<')
  expect(card({ guest: true, state: { blocked: { bob: true } } })).not.toContain('>Posts<')
  const remote = card({ guest: true, instance: 'other.test' })
  expect(remote).toContain('@bob@other.test')
  expect(remote).not.toContain('>Posts<')
})

test('self, blocked and pending policy views cannot use other account actions', () => {
  const self = card({ target: user('alice') })
  expect(self).toContain('Edit profile')
  expect(self).not.toContain('Open direct message')
  expect(self).not.toContain('New post')
  expect(self).not.toContain('>Posts<')
  const blocked = card({ state: { blocked: { bob: true } } })
  expect(blocked).toContain('You blocked this user.')
  expect(blocked).toContain('Unblock')
  expect(blocked).not.toContain('Open direct message')
  expect(blocked).not.toContain('>Posts<')
  const actions = (posts: boolean, compose: boolean) =>
    renderToStaticMarkup(<ProfileShortcuts posts={posts} compose={compose} open={noAction} />)
  expect(actions(true, true)).toContain('New post')
  expect(actions(false, true)).not.toContain('New post')
  expect(actions(true, false)).not.toContain('New post')
})

test('profile and contact buttons wrap at their label widths, including the last action', () => {
  const labels = (html: string, group = 'Profile actions') => {
    const row = new RegExp(`<div[^>]*aria-label="${group}"[^>]*>.*?</div>`).exec(html)?.[0] ?? ''
    expect(row).toContain('flex-wrap')
    expect(row).toContain('gap-(--space-xs)')
    const buttons = row.match(/<button[^>]*>.*?<\/button>/g) ?? []
    expect(new Set(buttons.map(button => button.match(/class="([^"]+)"/)?.[1])).size).toBe(1)
    return buttons.map(button => {
      expect(button).toContain('<svg')
      const tag = button.split('>')[0]
      expect(tag).toContain('max-w-full')
      expect(tag).not.toMatch(/\b(grow|flex-1)\b/)
      return button.replace(/<[^>]*>/g, '')
    })
  }
  const all = renderToStaticMarkup(
    <ProfileShortcuts posts compose open={noAction} edit={noAction} editServer={noAction} />
  )
  expect(labels(all)).toEqual([
    'View full profile',
    'Posts',
    'New post',
    'Edit profile',
    'Edit server profile',
  ])
  const full = renderToStaticMarkup(
    <ProfileShortcuts posts compose edit={noAction} editServer={noAction} />
  )
  expect(labels(full)).toEqual(['Edit profile', 'Edit server profile'])
  const owner = user('alice')
  const own = card({
    target: owner,
    switches: { server_profiles: true },
    state: {
      me: me('alice', { servers: [summary('club')] }),
      profile: { user: owner, server: 'club', x: 100, y: 200 },
    },
  })
  expect(labels(own)).toEqual(['View full profile', 'Edit profile', 'Edit server profile'])
  const other = card({ state: { token: Secret.of('profile-test') } })
  expect(labels(other, 'Contact')).toEqual(['Message', 'Write letter'])
  expect(labels(other)).toEqual(['View full profile'])
})

test('a guest session never inherits shortcuts or management from a matching signed-in account', () => {
  const html = card({ guest: true, state: { me: me('bob', { is_site_admin: true }) } })
  expect(html).toContain('>Posts<')
  for (const action of ['New post', 'Edit profile', 'Moderation', 'Following'])
    expect(html).not.toContain(action)
  const admin = card({ state: { me: me('alice', { is_site_admin: true }) } })
  expect(admin).toContain('Moderation')
  expect(admin).not.toContain('Ban site-wide')
})

test('automation and webhook profiles keep their own presentation and no social actions', () => {
  for (const key of ['@webhook:1', '@auto:2']) {
    const html = card({ target: user(key), guest: true })
    expect(html).toContain('cannot get messages')
    expect(html).not.toContain('data-profile-identity')
    expect(html).not.toContain('>Posts<')
    expect(html).not.toContain('View full profile')
  }
})

test('the expanded identity stays on the Profile tab with long names, a server alias and one scroller', () => {
  const alias = 'LongName'.repeat(12)
  const html = renderToStaticMarkup(
    <AccountProvider session={fixture({ guest: true })}>
      <FullProfile
        user={person}
        server="club"
        initial="profile"
        posts
        opener={null}
        close={noAction}
      >
        <ProfileHero
          titleId="identity"
          user={person}
          placed={shownUser(person, {
            name: alias,
            avatar_color: null,
            avatar_image: null,
            avatar_kind: null,
          })}
          named
          self={false}
          server="club"
          member={{ is_creator: true, is_admin: true, online: false }}
          remote={null}
          actor={null}
          banner="#123456"
          full
          sheet
          close={noAction}
        />
      </FullProfile>
    </AccountProvider>
  )
  expect(html).toContain('max-w-2xl')
  expect(html.match(/overflow-y-auto/g)).toHaveLength(1)
  expect(html.match(/data-profile-identity=/g)).toHaveLength(1)
  expect(html).toContain('aria-selected="true"')
  expect(html).toContain('>Profile<')
  expect(html).toContain('>Posts<')
  expect(html).not.toContain('Following')
  expect(html).toContain(alias)
  expect(html).toContain('data-account-name')
  expect(html).toContain('aria-label="View profile banner"')
  expect(html).toContain('aria-label="View profile picture"')
  expect(nestedInteractive(html)).toEqual([])
  expect(html).toContain('Bobby')
  expect(html).toContain('@bob')
  expect(html).toContain('Creator')
  expect(html).toContain('Admin')
  expect(html).toContain('Offline')
  expect(html.match(/aria-label="Close"/g)).toHaveLength(1)
})

test('loss of post access leaves details readable without opening a composer or a feed', () => {
  const html = renderToStaticMarkup(
    <AccountProvider session={fixture({ guest: true })}>
      <FullProfile
        user={person}
        server={null}
        initial="new"
        posts={false}
        opener={null}
        close={noAction}
      >
        <p>Profile details</p>
      </FullProfile>
    </AccountProvider>
  )
  expect(html).toContain('Profile details')
  expect(html).not.toContain('role="tablist"')
  expect(html).not.toContain('New post')
  expect(html).not.toContain('Following')
})

test('moderation and long role lists stay out of the compact action path', () => {
  const held = Array.from({ length: 12 }, (_, i) => role(i + 1, '#123456', 0n))
  const html = renderToStaticMarkup(
    <AccountProvider session={fixture()}>
      <MemberRoles
        roles={held}
        ownServer={false}
        edit={null}
        addable={[]}
        compact
        change={noAction}
      />
      <ProfileModeration
        actions={['kick', 'server_ban', 'timeout']}
        timedOut={false}
        run={noAction}
        notes={noAction}
      />
    </AccountProvider>
  )
  expect(html).toContain('Show all 12 roles')
  expect(html).not.toContain('>r4<')
  expect(html).not.toContain('Add role')
  expect(html).toContain('Moderation')
  expect(html).toContain('aria-expanded="false"')
  expect(html).not.toContain('Ban from server')
  expect(html).not.toContain('overflow-y-auto')
  expect(nestedInteractive(html)).toEqual([])
})

test('the touch send control follows the draft and the same policy as the input', () => {
  const message = (blocked: string | null) =>
    renderToStaticMarkup(
      <ProfileMessage
        text="hello"
        setText={noAction}
        send={noAction}
        placeholder={unnamed('Message')}
        blocked={blocked}
        limit={15}
      />
    )
  const ready = message(null)
  expect(ready).toContain('aria-label="Send message"')
  expect(ready).not.toContain(' disabled=')
  const off = message('Messages are off.')
  expect(off).toContain('Messages are off.')
  expect(off).toContain('aria-describedby')
  expect(off.match(/ disabled=/g)).toHaveLength(2)
})

test('profile placement accounts for narrow screens, enlarged text and the keyboard', () => {
  const html = card({ target: user('bob', { display_name: 'long'.repeat(50) }) })
  for (const token of [
    'w-88',
    'max-w-screen-inset',
    'max-h-screen-inset',
    'wrap-anywhere',
    'flex-wrap',
  ])
    expect(html).toContain(token)
  expect(html.match(/overflow-y-auto/g)).toHaveLength(1)
  for (const width of [320, 360, 768, 1280]) {
    for (const scale of [1, 2]) {
      const area = { left: 0, top: 0, width, height: 480 }
      const size = {
        width: Math.min(352 * scale, width - 2 * CARD_MARGIN),
        height: area.height - 2 * CARD_MARGIN,
      }
      const pos = placeAnchored({ point: { x: width - 10, y: 470 } }, size, area)
      expect(pos.left).toBeGreaterThanOrEqual(CARD_MARGIN)
      expect(pos.left + size.width).toBeLessThanOrEqual(width - CARD_MARGIN)
      expect(pos.top + size.height).toBeLessThanOrEqual(area.height - CARD_MARGIN)
    }
  }
})
