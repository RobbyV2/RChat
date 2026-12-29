import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterAddress, RemoteProfileContent } from '../../components/remote_profile'
import type { FedProfile } from '../api/gen'
import { AccountProvider } from '../client/react'
import { flush } from '../clock'
import { dialogLayout } from '../dialog_size'
import { connections } from '../fed/connections'
import type { Load } from '../load'
import { resetMasking, setMasking } from '../profanity'
import { loadOf, readyLoad } from './helpers/loads'
import { testAccount } from './test_account'

const host = 'letters.example:8443'
const username = 'mira'
const address = username + '@' + host
const profile: FedProfile = {
  username,
  display_name: 'Mira <a href="https://elsewhere.example">Jane</a>',
  avatar: false,
  identicon_bg: null,
}

function setup() {
  const account = testAccount('reader', 'https://home.example')
  const state = account.store.getInitialState()
  Object.assign(state, {
    instance: { host: 'home.example', fed: { majors: [1], features: ['profiles'] } },
    settings: { ...state.settings, fed: true, fed_profiles: true, instance_reports: true },
    avatarMode: 'identicon',
    guest: false,
  })
  const card = (load: Load<FedProfile> = readyLoad(profile), user = username, site = host) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RemoteProfileContent host={site} username={user} load={load} />
      </AccountProvider>
    )
  const trigger = (who = address, author = true) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterAddress address={who} author={author} />
      </AccountProvider>
    )
  return { account, state, card, trigger }
}

test('the trusted Letter address stays separate from the display name and remote media', () => {
  const { card, state } = setup()
  const html = card()
  expect(html).toContain('aria-label="Remote account"')
  expect(html).toContain('aria-label="View profile picture"')
  expect(html).toContain('Hosted by')
  expect(html).toContain('Letter address')
  expect(html).toContain(address)
  expect(html).toContain('Mira &lt;a')
  expect(html).not.toMatch(/<a\b|<script\b|src="https?:/)
  expect(html).toContain('Copy address')
  expect(html).toContain('Report profile')
  expect(html).toContain('moderators receive reports')
  state.settings = { ...state.settings, instance_reports: false }
  expect(card()).not.toMatch(/Report profile|moderators receive reports/)
})

test('a failed, pending or mismatched lookup never supplies a different identity', () => {
  const { card } = setup()
  for (const load of [
    readyLoad({ ...profile, username: 'other', avatar: true }),
    loadOf<FedProfile>(make => make.loading()),
    loadOf<FedProfile>(make => make.failed(new Error('Unavailable'))),
  ]) {
    const html = card(load)
    expect(html).toContain(address)
    expect(html).toContain('Report profile')
    expect(html).not.toMatch(/Hosted by|Mira &lt;a|<img\b/)
  }
})

test('masking and streamer mode suppress copying the raw address', async () => {
  const { state, card } = setup()
  state.streamer = true
  expect(card()).not.toContain('Copy address')
  expect(card()).not.toContain('View profile picture')
  expect(card()).not.toContain('alt="' + address + '"')
  state.streamer = false
  resetMasking()
  try {
    state.profanityReady = await setMasking(
      true,
      async () => (text: string) => text.replace('mira', '****')
    )
    expect(card()).toContain('data-masked-word')
    expect(card()).not.toContain('Copy address')
  } finally {
    resetMasking()
  }
  state.guest = true
  expect(card()).not.toMatch(/Copy address|Report profile/)
})

test('the remote button depends on the active session and existing host status', async () => {
  const { account, trigger, state } = setup()
  const requests: unknown[] = []
  account.api.call = (async (_op: unknown, args: unknown) => {
    requests.push(args)
    return { host, name: null, reachable: true, services: { profiles: true } }
  }) as typeof account.api.call
  expect(trigger()).not.toContain('<button')
  const stop = connections(account)
    .host(host)
    .subscribe(() => {})
  await flush()
  stop()
  expect(requests).toHaveLength(1)
  expect(requests[0]).toMatchObject({ path: { host } })
  expect(JSON.stringify(requests)).not.toContain(username)
  const html = trigger()
  expect(html).toContain('aria-haspopup="dialog"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('aria-label="View remote profile for ' + address + '"')
  expect(html).toMatch(/<button[^>]+app-target/)
  expect(trigger(address, false)).toMatch(/<button[^>]+app-target/)
  connections(account).outbox({ host, reachable: false })
  expect(trigger()).not.toContain('<button')
  expect(trigger()).toContain('can&#x27;t be reached')
  connections(account).outbox({ host, reachable: true })
  expect(trigger('mira@home.example')).not.toContain('<button')
  expect(setup().trigger()).not.toContain('<button')
  state.streamer = true
  expect(trigger()).toContain('aria-label="View remote profile"')
  state.guest = true
  expect(trigger()).not.toContain('<button')
  state.guest = false
  state.settings = { ...state.settings, fed_profiles: false }
  expect(trigger()).not.toContain('<button')
  state.settings = { ...state.settings, fed_profiles: true }
  expect(trigger()).toContain('<button')
  account.lifetime.endSession()
  expect(trigger()).not.toContain('<button')
  expect(requests).toHaveLength(1)
})

test('profile names and hosts can reflow independently at narrow widths and large type', () => {
  const { card } = setup()
  const site = 'h'.repeat(62) + '.' + 'd'.repeat(62) + '.example:8443'
  const name = 'a'.repeat(100)
  const display = 'س'.repeat(80)
  const html = card(readyLoad({ ...profile, username: name, display_name: display }), name, site)
  expect(html).toContain(name + '@' + site)
  expect(html).toContain(display)
  expect(html).toContain('dir="auto"')
  expect(html).toContain('dir="ltr"')
  expect(html.match(/wrap-anywhere/g)?.length).toBeGreaterThanOrEqual(3)
  expect(html.match(/flex-wrap/g)?.length).toBeGreaterThanOrEqual(2)
  expect(html).toContain('min-w-0 max-w-full grow basis-36')
  expect(html).not.toMatch(/overflow-y-auto|truncate|whitespace-nowrap/)
})

// A sizing check on the compact dialog's markup. At double text size on a
// phone the identity has to move below the avatar, while it fits on desktop.
test('the compact dialog can put the name below the avatar at 200% text', () => {
  const { card } = setup()
  const html = card()
  const { panel } = dialogLayout({ compact: true })
  expect(panel).toContain('max-w-sm')
  expect(panel).toContain('overflow-y-auto')
  const avatar = Number(/<img[^>]+width="(\d+)"/.exec(html)?.[1])
  const basis = Number(/\bbasis-(\d+)/.exec(html)?.[1]) / 4
  expect(avatar).toBeGreaterThan(0)
  expect(basis).toBeGreaterThan(0)
  for (const viewport of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      // The outer gutter stops growing at 16px. The panel insets still follow text size.
      const edge = Math.min(rem, 16)
      const inset = viewport < 640 ? 0.75 * rem : rem
      const space = Math.min(viewport - 2 * edge, 24 * rem) - 2 * inset
      expect(avatar).toBeLessThan(space)
      const fitsBeside = avatar + (basis + 0.75) * rem <= space
      if (!fitsBeside) expect(html).toMatch(/<header[^>]+flex-wrap/)
      if (basis * rem > space) expect(html).toMatch(/min-w-0 max-w-full grow basis-/)
      expect(fitsBeside).toBe(viewport >= 768 || rem === 16)
    }
  }
})
