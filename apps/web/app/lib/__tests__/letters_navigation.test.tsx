import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LettersPage } from '../../components/letters/letters_page'
import { ops } from '../api/gen'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import { draftKey, draftStorage, saveDraft } from '../letters/drafts'
import {
  canOpenLetters,
  hostedLetterCounts,
  letterComposeIntent,
  lettersUnread,
  localLetterRecipient,
  openLetters,
} from '../letters/navigation'
import type { PeerLetters } from '../p2p/letters/adapter'
import { drain } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { testClock } from './helpers/test_clock'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const listen = (source: { subscribe: (fn: () => void) => () => void }) =>
  own(
    source.subscribe(() => {}),
    stop => stop()
  )

function shown() {
  const account = testAccount('alice')
  own(client.shown, previous => (client.shown = previous))
  client.shown = () => account
  account.store.setState({
    goHome: destination =>
      account.store.setState({ home: true, lettersOpen: destination === 'letters' }),
  })
  return account
}

test('Letters commands recheck the shown account, login, privacy and owner policy', () => {
  const account = shown()
  const other = testAccount('alice', 'https://other.test')
  openLetters(other, true)
  expect(other.store.getState().lettersOpen).toBeFalsy()
  expect(letterComposeIntent(other).get()).toBeNull()
  const { store } = account
  const before = store.getState()
  expect(canOpenLetters(before)).toBe(true)
  const empty = { count: 0, items: [], more: false }
  const accountRules = {
    username: 'alice',
    session: account.lifetime.sessionMark(),
    value: {
      rev: 1,
      label: null,
      message: null,
      values: { letters: false },
      restricted: [],
      unenforceable: [],
      listed: empty,
      auto_join: empty,
    },
  }
  for (const patch of [
    { guest: true },
    { signedOut: true },
    { authExpired: true },
    { streamer: true },
    { me: null },
    { accountRules },
  ]) {
    store.setState({ ...before, ...patch })
    expect(canOpenLetters(store.getState())).toBe(false)
    openLetters(account, true)
    expect(store.getState().lettersOpen).toBeFalsy()
    expect(letterComposeIntent(account).get()).toBeNull()
  }
  expect(canOpenLetters({ ...before, accountRules: { ...accountRules, username: 'bob' } })).toBe(
    true
  )
})

test('compose is delivered once, survives a late acknowledgement and never replays on return', () => {
  const account = shown()
  const intent = letterComposeIntent(account)
  openLetters(account, true)
  expect(account.store.getState().lettersOpen).toBe(true)
  const first = intent.get()!
  expect(first.id).toBeGreaterThan(0)
  openLetters(account, true)
  first.consume()
  const second = intent.get()!
  expect(second.id).toBeGreaterThan(first.id)
  second.consume()
  expect(intent.get()).toBeNull()
  openLetters(account, true)
  openLetters(account)
  expect(intent.get()).toBeNull()
  openLetters(account, true)
  account.store.getState().goHome()
  account.store.getState().goHome('letters')
  expect(intent.get()).toBeNull()
  openLetters(account, true)
  account.store.setState({ streamer: true })
  expect(intent.get()).toBeNull()
  account.store.setState({ streamer: false })
  openLetters(account, true)
  account.lifetime.endSession()
  expect(intent.get()).toBeNull()
  expect(letterComposeIntent(account)).not.toBe(intent)
  expect(letterComposeIntent(account).get()).toBeNull()
})

test('profile compose accepts only one eligible local recipient from this login', () => {
  const account = shown()
  const { store } = account
  const intent = letterComposeIntent(account)
  store.setState({ blocked: { blocked: true } })
  for (const raw of [
    '',
    ' ',
    'bOb@other.test',
    'bob@instance.test',
    'bob,carol',
    'bob bob',
    'p2p:key',
    'blind:token',
    '@guest:session',
    'a'.repeat(101),
    'ALICE',
    'Blocked',
  ]) {
    expect(localLetterRecipient(account, raw)).toBeNull()
    openLetters(account, true, raw)
    expect(intent.get()).toBeNull()
  }
  account.credentialTarget = 'other'
  openLetters(account, true, 'bob')
  expect(store.getState().lettersOpen).toBeFalsy()
  account.credentialTarget = 'alice'
  const destinations: unknown[][] = []
  const go = store.getState().goHome
  store.setState({
    goHome: (...args) => {
      destinations.push(args)
      go(...args)
    },
  })
  openLetters(account, true, '  BoB  ')
  expect(destinations).toEqual([['letters']])
  expect(intent.get()?.recipient).toBe('bob')
  store.setState({ blocked: { bob: true } })
  expect(intent.get()).toBeNull()
  openLetters(account, true)
  expect(intent.get()?.recipient).toBeUndefined()
})

test('Write letter opens an editable hosted To field and leaves the ordinary draft alone', () => {
  const account = shown()
  const stored = new Map<string, string>()
  Object.assign(account.handoff, {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
    removeItem: (key: string) => stored.delete(key),
  })
  const personal = draftStorage(account.handoff, account.lifetime.sessionMark())
  const key = draftKey(account.conn.origin, 'alice', 'new')
  const draft = { to: ['dave'], cc: [], bcc: ['secret'], subject: 'Tomorrow', body: 'Saved text' }
  expect(saveDraft(personal, key, draft, 100)).toBe(true)
  const before = [...stored]
  openLetters(account, true, 'Carol')
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <LettersPage />
    </AccountProvider>
  )
  const to = html.match(/<input[^>]*data-letter-compose-to[^>]*>/)?.[0]
  expect(to).toContain('value="carol"')
  expect(to).not.toMatch(/\s(?:disabled|readOnly)(?:\s|=)/)
  expect(html).not.toMatch(/Saved text|value="dave"|value="secret"/)
  expect([...stored]).toEqual(before)
})

test('all badges and both folder layouts share hosted loads and discard obsolete counts', async () => {
  const clock = testClock()
  const account = shown()
  const requests: { signal?: AbortSignal; resolve: (value: unknown) => void }[] = []
  answerOp(
    account.api,
    ops.letters_counts,
    ({ signal }) => new Promise(resolve => requests.push({ signal, resolve }))
  )
  const rail = lettersUnread(account)
  const phone = lettersUnread(account)
  const folders = hostedLetterCounts(account)
  const offRail = listen(rail)
  const offPhone = listen(phone)
  const offFolders = listen(folders)
  expect(rail.get()).toBe(0)
  await drain()
  expect(requests).toHaveLength(1)
  requests[0].resolve({ inbox: 4, requests: 21 })
  await drain()
  expect(phone.get()).toBe(4)
  expect(folders.get()).toEqual({ inbox: 4, requests: 21 })
  offRail()
  folders.refresh()
  folders.refresh()
  await drain()
  expect(requests).toHaveLength(2)
  account.store.setState({ streamer: true })
  expect(requests[1].signal?.aborted).toBe(true)
  requests[1].resolve({ inbox: 17, requests: 1 })
  await drain()
  expect(phone.get()).toBe(0)
  expect(folders.get()).toBeNull()
  account.store.setState({ streamer: false })
  await drain()
  requests[2].resolve({ inbox: -3, requests: 0 })
  await drain()
  expect(phone.get()).toBe(0)
  clock.advance(60_000)
  await drain()
  expect(requests).toHaveLength(4)
  offFolders()
  offPhone()
  expect(requests[3].signal?.aborted).toBe(true)
  clock.advance(60_000)
  await drain()
  expect(requests).toHaveLength(4)
})

test('live peer inboxes count once, ignore parked identities and drop late reads on logout', async () => {
  const account = shown()
  const peer = createPeerFixture(account, 'alice')
  const updates = new Set<() => void>()
  const late = Promise.withResolvers<number>()
  let read = () => Promise.resolve(3)
  const letters = {
    unread: () => read(),
    subscribe(fn: () => void) {
      updates.add(fn)
      return () => void updates.delete(fn)
    },
  } as PeerLetters
  peer.p2p.letters = () => letters
  seedPeer(peer, { enabled: true, account: 'alice', me: 'identity' })
  answerOp(account.api, ops.letters_counts, () => ({ inbox: 2, requests: 9 }))
  const unread = lettersUnread(account)
  listen(unread)
  listen(lettersUnread(account))
  await drain()
  expect(unread.get()).toBe(5)
  expect(updates.size).toBe(1)
  seedPeer(peer, { enabled: false })
  expect(unread.get()).toBe(2)
  expect(updates.size).toBe(0)
  seedPeer(peer, { enabled: true })
  await drain()
  expect(unread.get()).toBe(5)
  seedPeer(peer, { elsewhere: true })
  expect(unread.get()).toBe(2)
  expect(updates.size).toBe(0)
  seedPeer(peer, { elsewhere: false, reader: true })
  await drain()
  expect(unread.get()).toBe(2)
  seedPeer(peer, { reader: false })
  await drain()
  expect(unread.get()).toBe(5)
  account.store.setState(s => ({ settings: { ...s.settings, p2p: false } }))
  expect(unread.get()).toBe(2)
  expect(updates.size).toBe(0)
  account.store.setState(s => ({ settings: { ...s.settings, p2p: true } }))
  await drain()
  expect(unread.get()).toBe(5)
  read = () => late.promise
  updates.forEach(fn => fn())
  account.lifetime.endSession()
  late.resolve(8)
  await drain()
  expect(unread.get()).toBe(0)
  expect(updates.size).toBe(0)
  expect(lettersUnread(account).get()).toBe(0)
})

test('the page names the mailbox and Home exit without exposing mail or identity when hidden', () => {
  const account = shown()
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <LettersPage />
      </AccountProvider>
    )
  const html = render()
  expect(html).toContain('aria-label="Back to Home"')
  expect(html).toMatch(/<h1[^>]*>Letters<\/h1>/)
  expect(html).toContain('alice@instance.test')
  expect(html).toContain('New letter')
  Object.assign(account.store.getInitialState(), { streamer: true })
  const hidden = render()
  expect(hidden).toContain('Letters are unavailable')
  expect(hidden).not.toContain('alice')
  expect(hidden).not.toContain('New letter')
})
