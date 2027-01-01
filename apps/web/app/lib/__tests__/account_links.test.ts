import { expect, test } from 'bun:test'
import { hasStashedConfig, stashConfig, takeStashedConfig } from '../config_transfer'
import { openDeepLink, type LinkEnv } from '../deep_links'
import { endpointsFrom, InstanceConnection } from '../instances'
import { stashInvite, takeStashedInvite } from '../invite'
import { me } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount, testSession } from './test_account'

function inTab(run: () => void) {
  const old = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const values = new Map<string, string>()
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      sessionStorage: {
        getItem: (k: string) => values.get(k) ?? null,
        setItem: (k: string, v: string) => values.set(k, v),
        removeItem: (k: string) => values.delete(k),
      },
    },
  })
  try {
    run()
  } finally {
    if (old) Object.defineProperty(globalThis, 'window', old)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

test('invite and config handoffs distinguish accounts at the same origin', () => {
  const a = testAccount('alice')
  const b = testAccount('bob')
  inTab(() => {
    for (const [owner, password] of [
      [a, 'first'],
      [b, 'second'],
    ] as const)
      stashInvite({ server: 'club', password }, owner.handoff)
    expect(takeStashedInvite('club', null, b.handoff)?.password).toBe('second')
    expect(takeStashedInvite('club', null, a.handoff)?.password).toBe('first')
    stashConfig({ v: 1, theme: 'dark' }, ['theme'], a.handoff)
    expect(hasStashedConfig(b.handoff)).toBe(false)
    expect(takeStashedConfig(a.handoff)?.doc.theme).toBe('dark')
    a.inviteUpdates.staleInvites('club')
    expect(b.inviteUpdates.inviteVersion('club')).toBe(0)
  })
})

test('an invite replaced during sign-in is consumed once in the originating session', () => {
  const origin = 'https://remote.test'
  const guest = testSession(new InstanceConnection(endpointsFrom(origin, null)))
  const other = testSession(new InstanceConnection(endpointsFrom(origin, null)))
  const signedIn = testAccount('alice', origin)
  inTab(() => {
    stashInvite({ server: 'club', password: 'first' }, guest.handoff)
    expect(takeStashedInvite('club', null, other.handoff)).toBeNull()
    guest.store.setState({ me: me('alice') })
    stashInvite({ server: 'club', password: 'second' }, guest.handoff)
    expect(takeStashedInvite('club', null, guest.handoff)?.password).toBe('second')
    expect(takeStashedInvite('club', null, guest.handoff)).toBeNull()
    stashInvite({ server: 'club', password: 'third' }, guest.handoff)
    expect(takeStashedInvite('club', null, signedIn.handoff)?.password).toBe('third')
  })
})

test('a deep link drops a deferred switch or page load when its owner changes', async () => {
  const confirm = Promise.withResolvers<boolean>()
  const calls: string[] = []
  let current = true
  const env: LinkEnv = {
    homeOrigin: 'https://one.test',
    appLinks: false,
    current: () => current,
    known: () => false,
    confirmSwitch: () => confirm.promise,
    route: async (origin, path) => {
      calls.push(origin + path)
    },
    fail: msg => {
      calls.push(msg)
    },
  }
  const link = 'rchat://two.test/invite/club/'
  const first = openDeepLink(link, env)
  current = false
  confirm.resolve(true)
  await first
  expect(calls).toEqual([])
  current = true
  await openDeepLink(link, env)
  expect(calls).toEqual(['https://two.test/invite/club/'])
})

test('P2P inbox preferences and palette sources follow the supplied account', () => {
  const a = testAccount('alice')
  const b = testAccount('bob')
  let changed = 0
  createPeerFixture(b, 'bob')
  const offInbox = b.inbox.adapterOf('p2p:main')!.subscribe!(() => changed++)
  try {
    a.store.setState(s => ({ notifyPrefs: { ...s.notifyPrefs, desktop: true } }))
    expect(changed).toBe(0)
    b.store.setState(s => ({ notifyPrefs: { ...s.notifyPrefs, desktop: true } }))
    expect(changed).toBe(1)
    expect(a.indexer.indexSource('p2p')).toBeUndefined()
    expect(b.indexer.indexSource('p2p')).not.toBeUndefined()
  } finally {
    offInbox()
  }
})
