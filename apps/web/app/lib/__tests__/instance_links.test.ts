import { expect, test } from 'bun:test'
import { selectLinkOwner } from '../client/link_selection'
import { client } from '../client/client'
import { messageInstanceTarget, routeInstanceLink } from '../client/instance_links'
import { endpointsFrom, InstanceConnection } from '../instances'
import { testAccount, testSession } from './test_account'
import { loginHref } from '../../login/account_login'

test('zero, one and multiple candidates, remembered owner, actor, and recency ties', () => {
  const choose = (users: string[], preference?: string, actor?: string) =>
    selectLinkOwner(users, preference, actor, name => (name === 'carol' ? 2 : 0))
  expect(choose([], 'missing')).toEqual({ kind: 'add' })
  expect(choose(['alice'], 'missing')).toEqual({ kind: 'open', owner: 'alice' })
  expect(choose(['alice', 'carol'], 'alice', 'carol')).toEqual({ kind: 'open', owner: 'alice' })
  expect(choose(['alice', 'carol'], 'gone', 'carol')).toEqual({ kind: 'open', owner: 'carol' })
  expect(choose(['alice', 'carol'], undefined, 'other')).toEqual({ kind: 'choose', owner: 'carol' })
  expect(choose(['bob', 'alice'])).toEqual({ kind: 'choose', owner: 'bob' })
})

test('ordinary links require an exact recognized origin and an app route', () => {
  const owner = testAccount('alice', 'https://beta.test:8443')
  for (const href of [
    'http://beta.test:8443/dm/1/5/',
    'https://beta.test/dm/1/5/',
    'https://beta.test:8443/blog',
    'https://a@beta.test:8443/invite/main/',
  ])
    expect(messageInstanceTarget(owner, href)).toBeNull()
  expect(messageInstanceTarget(owner, 'https://beta.test:8443/i/abc234/')).toEqual({
    origin: owner.conn.origin,
    path: '/i/abc234/',
  })
  expect(messageInstanceTarget(owner, 'rchat://other.test/i/abc234/')).toEqual({
    origin: 'https://other.test',
    path: '/i/abc234/',
  })
})

test('a guest link leaving login writes the account entry without scheduling a router update', async () => {
  const origin = 'http://127.0.0.1:3470'
  const source = testAccount('alice', 'https://source.test')
  const guest = testSession(new InstanceConnection(endpointsFrom(origin, null)))
  guest.store.setState({ guest: true })
  const steps: unknown[] = []
  class BrowserHistory {
    pushState(state: unknown, _title: string, path: string) {
      steps.push([state, path])
    }
  }
  // Next wraps the instance method to queue another history write after the current event.
  const history = Object.assign(new BrowserHistory(), {
    pushState: () => steps.push('router update'),
  })
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const shown = client.shown
  try {
    client.shown = () => source
    Object.defineProperty(globalThis, 'window', {
      configurable: true,
      value: {
        History: BrowserHistory,
        history,
        location: Object.assign(new URL('/login/', source.conn.origin), {
          reload: () => steps.push('reload'),
        }),
      },
    })
    await routeInstanceLink(source, { origin, path: '/' }, guest)
    expect(steps).toEqual([
      [{ acct: '~guest@127.0.0.1:3470', rchatOrigin: origin }, '/@127.0.0.1:3470/'],
      'reload',
    ])
  } finally {
    client.shown = shown
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  }
})

test('post links stay on known instances and private peer ids stay out of login queries', () => {
  const owner = testAccount('alice', 'https://posts.test')
  const author = 'A'.repeat(43)
  const id = '0123456789ab' + 'A'.repeat(22)
  const peer = '/p/#post/' + author + '/' + id
  for (const path of [peer, '/users/bob/posts/1/']) {
    expect(messageInstanceTarget(owner, owner.conn.origin + path)).toEqual({
      origin: owner.conn.origin,
      path,
    })
    expect(messageInstanceTarget(owner, 'https://unknown.test' + path)).toBeNull()
  }
  for (const next of [peer, peer + '/corrupt']) {
    const href = loginHref(next, { username: 'alice', host: 'posts.test' })
    const url = new URL(href, owner.conn.origin)
    expect(url.searchParams.get('next')).toBe('/@alice@posts.test/p/')
    expect(url.hash).toBe(next.slice(3))
  }
})

test('superseding navigation retires a chooser and prevents accepting the stale link', async () => {
  const source = testAccount('alice', 'https://alpha.choice.test')
  const a = testAccount('alice', 'https://beta.choice.test')
  const b = testAccount('bob', a.conn.origin)
  const previous = client.shown
  client.shown = () => source
  try {
    const pending = routeInstanceLink(source, {
      origin: a.conn.origin,
      path: '/invite/club/#password=Mixed',
    })
    const dialog = source.store.getState().activeDialog
    expect(dialog?.kind).toBe('instance_link')
    source.store.cancelNavigation()
    source.store.setState({ home: true })
    if (dialog?.kind === 'instance_link') dialog.accept('bob')
    await pending
    expect(source.store.getState().activeDialog).toBeNull()
    expect(b.store.getState().invite).toBeNull()
    expect(client.shown()).toBe(source)
  } finally {
    client.shown = previous
  }
})

test('an account that reauthenticates while a chooser is open needs a new click', async () => {
  const source = testAccount('actor', 'https://alpha.reauth.test')
  const target = testAccount('bob', 'https://beta.reauth.test')
  testAccount('carol', target.conn.origin)
  const previous = client.shown
  client.shown = () => source
  try {
    const pending = routeInstanceLink(source, { origin: target.conn.origin, path: '/invite/main/' })
    const dialog = source.store.getState().activeDialog
    expect(dialog?.kind).toBe('instance_link')
    target.lifetime.endSession()
    if (dialog?.kind === 'instance_link') dialog.accept('bob')
    await pending
    expect(target.store.getState().invite).toBeNull()
    expect(source.store.getState().error).toBe('Sign in again to open this link.')
  } finally {
    client.shown = previous
  }
})

test('a signup link starts a fresh sign-in at its own instance and keeps the code out of serialized navigation', async () => {
  const owner = testAccount('alice', 'https://alpha.registration.test')
  const target = testAccount('bob', 'https://beta.registration.test:8443')
  const code = 'one-two-three-four'
  const path = '/signup/#code=' + code
  expect(messageInstanceTarget(owner, owner.conn.origin + path)).toEqual({
    origin: owner.conn.origin,
    path,
  })
  expect(messageInstanceTarget(owner, 'rchat://beta.registration.test:8443' + path)).toEqual({
    origin: target.conn.origin,
    path,
  })
  expect(messageInstanceTarget(owner, 'https://unknown.registration.test' + path)).toBeNull()
  expect(
    messageInstanceTarget(owner, target.conn.origin + '/@bob@beta.registration.test:8443' + path)
  ).toBeNull()
  expect(messageInstanceTarget(owner, target.conn.origin + '/signup/?code=' + code)).toBeNull()
  const previous = client.shown
  client.shown = () => owner
  try {
    await routeInstanceLink(owner, { origin: target.conn.origin, path })
    const dialog = owner.store.getState().activeDialog
    expect(dialog?.kind).toBe('add_instance')
    expect(JSON.stringify(dialog)).not.toContain(code)
    if (dialog?.kind === 'add_instance') {
      expect(dialog.origin).toBe(target.conn.origin)
      expect(dialog.signupCode?.()).toBe(code)
    }
    expect(client.shown()).toBe(owner)
  } finally {
    owner.store.getState().closeDialog()
    client.shown = previous
  }
})
