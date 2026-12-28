import { LetterComposer } from '../../components/letters/letter_composer'
import { hostedPostRefusal } from '../hosted_slowmode'
import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AddFriendBox } from '../../components/friends'
import { PolicySummary } from '../../components/settings/account_limits'
import { startAccountPolicy, type AccountPolicy } from '../account_policy'
import { paletteCtx } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { paletteCommands } from '../actions/palette'
import { runAction } from '../actions/registry'
import { ApiError } from '../api'
import { ops } from '../api/gen'
import { AccountProvider } from '../client/react'
import {
  accountSettings,
  callBlock,
  createBlock,
  dmOpenBlock,
  dmWriteBlock,
  friendBlock,
  joinBlock,
  leaveBlock,
  letterBlock,
  messageLimit,
  policyOf,
  searchBlock,
  siteDefaults,
  uploadLimit,
  withPolicy,
  withSiteSettings,
} from '../policy'
import { Secret } from '../secret'
import type { InstanceInfo } from '../types'
import { dmWith, drain, me, msg, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

const policy = (values: Record<string, unknown>): AccountPolicy => ({
  label: 'Class account',
  message: 'Ask the office for help.',
  restricted: Object.keys(values),
  values,
  unenforceable: [],
  listed: { count: 0, items: [], more: false },
  auto_join: { count: 1, items: [{ key: 'classroom', name: 'Classroom' }], more: false },
  rev: 4,
})

const actor = (values: Record<string, unknown>) => {
  const account = testAccount('alice')
  const { store } = account
  const rules = {
    username: 'alice',
    session: account.lifetime.sessionMark(),
    value: policy(values),
  }
  store.setState(s =>
    withPolicy(s, rules, {
      ...s.settings,
      p2p: true,
      calls: true,
      server_search: true,
      friend_requests: true,
      server_creation: 'everyone',
      server_joining: 'everyone',
    })
  )
  Object.assign(store.getInitialState(), store.getState())
  return account
}

test('effective settings stay with one login, allow account exceptions and preserve instance caps', () => {
  const a = actor({
    p2p: true,
    calls: false,
    server_search: true,
    server_creation: 'everyone',
    registration: 'closed',
    unknown: true,
  })
  const { store } = a
  const original = store.getState()
  const defaults = { ...siteDefaults(original), server_search: false, p2p: false }
  store.setState(withSiteSettings(original, defaults))
  const current = store.getState()
  expect(siteDefaults(current)).toBe(defaults)
  expect(current.settings.p2p).toBe(false)
  expect(current.settings.server_search).toBe(true)
  expect(current.settings.calls).toBe(false)
  expect(current.settings.registration).toBe(defaults.registration)
  expect(current.settings).not.toHaveProperty('unknown')
  expect(defaults.calls).toBe(true)
  expect(createBlock(current)).toBeNull()
  expect(callBlock(current)).toBe('Calls are off for your account.')
  expect(accountSettings({ ...current, me: me('bob') })).toBe(defaults)
  expect(accountSettings({ ...current, guest: true })).toBe(defaults)
  a.lifetime.endSession()
  expect(policyOf(current)).toBeNull()
  expect(accountSettings(current)).toBe(defaults)
  expect(withPolicy(current, null).settings).toBe(defaults)
})

test('profile choices cannot widen an account visibility cap or a tighter instance setting', () => {
  const { store } = actor({ profile_visibility: 'public_servers' })
  const initial = store.getState()
  const open = {
    ...siteDefaults(initial),
    profile_visibility: 'everyone' as const,
    profile_choices: 'any' as const,
  }
  const projected = withSiteSettings(initial, open)
  expect(projected.settings.profile_visibility).toBe('public_servers')
  expect(projected.settings.profile_choices).toBe('narrower')
  expect(open.profile_choices).toBe('any')
  const strict = withSiteSettings(initial, {
    ...open,
    profile_visibility: 'shared',
    profile_choices: 'site',
  })
  expect(strict.settings.profile_visibility).toBe('shared')
  expect(strict.settings.profile_choices).toBe('site')
})

test('locked membership applies only to named auto-joins, and server limits survive old settings', () => {
  const s = actor({
    server_leave: false,
    server_joining: 'nobody',
    server_creation: 'nobody',
    server_search: false,
    message_chars: 28,
    upload_mib: 4,
  }).store.getState()
  expect(leaveBlock(s, 'classroom')).toBe("You can't leave this server.")
  expect(leaveBlock(s, 'elsewhere')).toBeNull()
  expect(createBlock(s)).toContain('your account')
  expect(joinBlock(s)).toContain('your account')
  expect(searchBlock(s)).toContain('your account')
  expect(messageLimit(s, 100)).toBe(28)
  expect(messageLimit(s, 15)).toBe(15)
  expect(uploadLimit(s, 30 * 1024 ** 2)).toBe(4 * 1024 ** 2)
  expect(uploadLimit(s, 1024)).toBe(1024)
  const older = { ...s, ...withPolicy(s, null) }
  expect(createBlock(older)).toContain('your account')
  expect(joinBlock(older)).toBeNull()
  expect(searchBlock(older)).toBeNull()
  expect(messageLimit(older, 100)).toBe(100)
})

test('new DM limits preserve existing conversations and notes to self, separate from writing', () => {
  const s = actor({ dm_creation: 'nobody', dm_writes: false }).store.getState()
  const existing = { ...s, dms: [dmWith(8, user('bob'))] }
  expect(dmOpenBlock(existing, 'bob')).toBeNull()
  expect(dmOpenBlock(existing, 'alice')).toBeNull()
  expect(dmOpenBlock(existing, 'carol')).toContain('New conversations')
  expect(dmWriteBlock(existing, 'bob')).toContain('DMs are off')
  expect(dmWriteBlock(existing, 'alice')).toBeNull()
  expect(hostedPostRefusal(existing, 'd8', 0)?.message).toBe('DMs are off for your account.')
  const thread = {
    ...existing,
    panel: { kind: 'thread' as const, root: msg(25, { channel_id: null, dm_id: 8 }) },
  }
  expect(hostedPostRefusal(thread, 't25', 0)?.message).toBe('DMs are off for your account.')
  const notes = { ...s, dms: [dmWith(8, user('alice'), { is_self: true })] }
  expect(hostedPostRefusal(notes, 'd8', 0)).toBeNull()
})

test('a stale palette command rechecks the current login before opening a dialog', async () => {
  registerAppActions()
  const account = actor({ server_creation: 'everyone' })
  const { store } = account
  const ctx = paletteCtx(store.getState(), account)
  const item = paletteCommands(ctx).find(row => row.id === 'create_server')
  expect(item?.disabled).toBe(false)
  store.setState(s =>
    withPolicy(s, {
      username: 'alice',
      session: account.lifetime.sessionMark(),
      value: policy({ server_creation: 'nobody' }),
    })
  )
  await item?.run()
  expect(store.getState().activeDialog).toBeNull()
})

test('a blocked friend action stays visible, explains the rule and cannot run from a shortcut', async () => {
  registerAppActions()
  const a = actor({ friend_requests: false, server_creation: 'nobody', p2p: false })
  const s = a.store.getState()
  const ctx = paletteCtx(s, a)
  const commands = paletteCommands(ctx)
  const add = commands.find(r => r.id === 'add_friends')
  expect(add?.disabled).toBe(true)
  expect(commands.find(r => r.id === 'join_p2p_server')).toMatchObject({
    disabled: true,
    subtitle: 'P2P is off for your account.',
  })
  expect(add?.subtitle).toBe(friendBlock(s) ?? undefined)
  expect(commands.find(r => r.id === 'account.limits')).not.toBeUndefined()
  expect(await runAction('create_server', ctx)).toBe(false)
  expect(a.store.getState().activeDialog).toBeNull()
  const box = renderToStaticMarkup(
    <AccountProvider session={a}>
      <AddFriendBox />
    </AccountProvider>
  )
  expect(box).toContain('Friend requests are off for your account.')
  expect(box).toContain('disabled=""')
  expect(box).not.toContain('Class account')
})

test('the account limits view shows public copy, quotas, and only returned servers', () => {
  const a = actor({ upload_mib: 4, message_chars: 120, servers_per_account: 0 })
  const html = renderToStaticMarkup(
    <AccountProvider session={a}>
      <PolicySummary policy={policyOf(a.store.getState())!} />
    </AccountProvider>
  )
  expect(html).toContain('Class account')
  expect(html).toContain('Ask the office for help.')
  expect(html).toContain('4 MB')
  expect(html).toContain('120 characters')
  expect(html).toContain('Classroom')
  expect(html).not.toContain('0 servers')
})

test('Letters checks hidden recipients before review and scheduling, without blocking local messages', () => {
  const a = actor({ letters_remote: 'off', letters_files: false })
  const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
  const render = (reschedule?: number | null, sealed = false) =>
    renderToStaticMarkup(
      <AccountProvider session={a}>
        <LetterComposer
          account="alice"
          home={a.conn.origin}
          storage={storage}
          draftId="test"
          initial={{
            to: ['bob'],
            bcc: ['carol@remote.test'],
            subject: 'Tomorrow',
            body: 'Meet at ten',
            sealed,
          }}
          onSend={async () => {}}
          onSchedule={async () => {}}
          reschedule={reschedule}
        />
      </AccountProvider>
    )
  for (const html of [render(), render(null), render(123456)]) {
    expect(html).not.toContain('Record voice message')
    expect(html).toContain('Letters to other instances are off for your account.')
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>[\s\S]*(Send later|Save and schedule)/)
  }
  const sealed = render(undefined, true)
  expect(sealed).not.toContain('Record voice message')
  expect(sealed).toContain('Files in Letters are off for your account.')
  expect(sealed).toMatch(/<input(?=[^>]*type="file")[^>]*disabled=""/)
  expect(sealed).toMatch(/<button(?=[^>]*type="submit")[^>]*disabled=""/)
  expect(letterBlock(a.store.getState(), false, false)).toBeNull()
  expect(letterBlock(a.store.getState(), false, true)).toContain('Files')
})

function page() {
  for (const key of ['window', 'document']) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key)
    own(key, name => {
      if (old) Object.defineProperty(globalThis, name, old)
      else Reflect.deleteProperty(globalThis, name)
    })
    const value = Object.assign(new EventTarget(), {
      visibilityState: 'visible',
      location: new URL('https://client.test'),
    })
    Object.defineProperty(globalThis, key, { value, configurable: true })
  }
}

test('a stale refresh cannot undo a new rule, transient errors keep it and sign-out restores defaults', async () => {
  const account = testAccount('alice')
  const { store } = account
  page()
  const answers: ReturnType<typeof Promise.withResolvers<AccountPolicy>>[] = []
  answerOp(account.api, ops.account_policy, () => {
    const reply = Promise.withResolvers<AccountPolicy>()
    answers.push(reply)
    return reply.promise
  })
  const settings = { ...store.getState().settings, p2p: true, friend_requests: true }
  store.setState({ token: Secret.of('alice-session'), settings })
  own(startAccountPolicy(account), stop => stop())
  expect(store.getState().settings.p2p).toBe(false)
  store.setState({ policyRevision: 1 })
  expect(answers).toHaveLength(2)
  answers[1].resolve(policy({ friend_requests: false, p2p: false }))
  await drain()
  answers[0].resolve(policy({ friend_requests: true, p2p: true }))
  await drain()
  expect(store.getState().settings.friend_requests).toBe(false)
  expect(store.getState().settings.p2p).toBe(false)
  window.dispatchEvent(new Event('focus'))
  answers[2].reject(new ApiError('Busy', 503))
  await drain()
  expect(store.getState().settings.friend_requests).toBe(false)
  store.setState({ me: null, token: null })
  expect(store.getState().accountRules).toBeNull()
  expect(store.getState().settings).toBe(settings)
})

test('leave restrictions cover every auto-join page, without repeatedly fetching unchanged pages', async () => {
  const a = testAccount('alice')
  page()
  a.store.setState({ token: Secret.of('alice-session') })
  const rules = policy({ server_leave: false })
  rules.auto_join.count = 2
  rules.auto_join.more = true
  const requests: string[] = []
  // Exercise the generated decoders too. Individual policy values are JSON
  // scalars, not objects, and the first cursor is the last visible key.
  a.api.send = async (method, path) => {
    requests.push(method + ' ' + path)
    return Response.json(
      path === '/me/policy'
        ? rules
        : { count: 2, more: false, items: [{ key: 'lab', name: 'Lab' }] }
    )
  }
  own(startAccountPolicy(a), stop => stop())
  await drain()
  expect(leaveBlock(a.store.getState(), 'lab')).toBe("You can't leave this server.")
  expect(leaveBlock(a.store.getState(), 'club')).toBeNull()
  window.dispatchEvent(new Event('focus'))
  await drain()
  expect(requests).toEqual([
    'GET /me/policy',
    'GET /me/policy/servers?list=auto_join&cursor=classroom',
    'GET /me/policy',
  ])
})

test('an older instance returns 404 once per session and restores its original P2P setting', async () => {
  const account = testAccount('alice')
  const { store } = account
  page()
  let attempts = 0
  answerOp(account.api, ops.account_policy, () => {
    attempts++
    throw new ApiError('Not found', 404)
  })
  store.setState(s => ({
    token: Secret.of('alice-session'),
    settings: { ...s.settings, p2p: true },
  }))
  own(startAccountPolicy(account), stop => stop())
  await drain()
  expect(store.getState().settings.p2p).toBe(true)
  expect(store.getState().policyPending).toBe(false)
  store.setState({ policyRevision: 1 })
  window.dispatchEvent(new Event('focus'))
  await drain()
  expect(attempts).toBe(1)
})

test('an instance upgrade rechecks an unsupported policy without a new login', async () => {
  const a = testAccount('alice')
  page()
  const instance = (version: string) => ({ id: 'home', version, features: {} }) as InstanceInfo
  let attempts = 0
  answerOp(a.api, ops.account_policy, () => {
    if (++attempts === 1) throw new ApiError('Not found', 404)
    return policy({ p2p: false })
  })
  a.store.setState(s => ({
    token: Secret.of('alice-session'),
    instance: instance('0.8.1'),
    settings: { ...s.settings, p2p: true },
  }))
  own(startAccountPolicy(a), stop => stop())
  await drain()
  expect(a.store.getState().settings.p2p).toBe(true)
  a.store.setState({ instance: instance('0.8.1') })
  expect(attempts).toBe(1)
  a.store.setState({ instance: instance('0.9.0') })
  expect(a.store.getState().settings.p2p).toBe(false)
  await drain()
  expect(attempts).toBe(2)
  expect(policyOf(a.store.getState())?.values.p2p).toBe(false)
  a.store.setState({ instance: null })
})
