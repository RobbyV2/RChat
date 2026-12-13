import { afterEach, beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import AdminDialogs from '../../components/admin/dialogs'
import { AccountBody } from '../../components/admin/users'
import { ctxFor, paletteCtx } from '../actions/ctx'
import { menuItems } from '../actions/menu'
import { paletteCommands } from '../actions/palette'
import { registerAppActions } from '../actions/index'
import { actionById, runAction } from '../actions/registry'
import { api } from './home_instance'
import { instanceAuditLine } from '../instance_audit'
import { useStore } from '../store'
import type { InstanceAuditEntry } from '../types'
import { drain, me, msg, user } from './fixtures'
import { Secret } from '../secret'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'

const realRemove = api.call
const initial = useStore.getInitialState()
const saved = { ...initial }

beforeAll(registerAppActions)

afterEach(() => {
  api.call = realRemove
  Object.assign(initial, saved)
  useStore.setState({ ...saved })
})

const entry = (over: Partial<InstanceAuditEntry> = {}): InstanceAuditEntry => ({
  id: 1,
  at: 1_700_000_000,
  actor: 'root',
  action: 'user.remove_phrase',
  target: 'bob',
  detail: {},
  ...over,
})

const text = (e: InstanceAuditEntry) =>
  instanceAuditLine(e)
    .map(p => p.text)
    .join('')

test('audit lines name who did what to whom, and mark names', () => {
  expect(text(entry())).toBe('root removed the backup phrase of bob')
  expect(
    instanceAuditLine(entry())
      .filter(p => p.name)
      .map(p => p.text)
  ).toEqual(['root', 'bob'])
  expect(text(entry({ actor: null, target: null }))).toBe(
    'Deleted user removed the backup phrase of a deleted user'
  )
  expect(text(entry({ action: 'sso.config', target: null }))).toBe('root sso.config')
  expect(text(entry({ action: 'sso.config', target: 'okta' }))).toBe('root sso.config okta')
})

const signIn = (part: Partial<typeof initial>) =>
  Object.assign(initial, {
    token: 'tok',
    me: me('root', { is_site_admin: true }),
    ...part,
  })

const render = (part: Partial<typeof initial>) => {
  signIn(part)
  return renderToStaticMarkup(<AdminDialogs />)
}

test('an account page offers to remove a backup phrase, except on their own', () => {
  signIn({})
  const bob = renderToStaticMarkup(
    <AccountBody user={user('bob', { display_name: 'Bobby' })} mine={false} facts={null} />
  )
  expect(bob.match(/Remove backup phrase/g)?.length).toBe(1)
  expect(bob).toContain('Ban site-wide')
  expect(bob).toContain('Delete account')
  expect(bob).toContain('Bobby')
  const own = renderToStaticMarkup(<AccountBody user={user('root')} mine facts={null} />)
  expect(own).not.toContain('Remove backup phrase')
  expect(own).not.toContain('Ban site-wide')
})

test('the confirm dialog says it only removes a way back in', () => {
  const html = render({ activeDialog: { kind: 'remove_phrase_confirm', username: 'bob' } })
  expect(html).toContain('Remove Backup Phrase')
  expect(html).toContain('<span class="streamer">bob</span>')
  expect(html).toContain('only removes a way back in')
  expect(/admin/i.test(html)).toBe(false)
  const other = render({
    activeDialog: { kind: 'remove_phrase_confirm', username: 'bob' },
    me: me('alice', { is_site_admin: false }),
  })
  expect(other).toBe('')
})

test('removing a phrase says whether one was set', async () => {
  const asked: string[] = []
  let removed = true
  answerOp(api, ops.admin_remove_phrase, a =>
    (async (username: string) => {
      asked.push(username)
      return { removed }
    })(a.path.username)
  )
  useStore.setState({ token: Secret.of('tok'), me: me('root', { is_site_admin: true }) })
  await useStore.getState().adminRemovePhrase('bob')
  expect(useStore.getState().toast?.text).toBe('Backup phrase removed')
  removed = false
  await useStore.getState().adminRemovePhrase('bob')
  expect(useStore.getState().toast?.text).toBe('No backup phrase was set')
  expect(asked).toEqual(['bob', 'bob'])
})

test('only the site admin gets Remove backup phrase on a person, never in the bare palette', async () => {
  const a = actionById('admin_remove_phrase')
  expect([a?.scope, a?.danger, a?.targets]).toEqual(['admin', true, ['member', 'message']])
  const bob = user('bob', { display_name: 'alice' })
  const onRow = () =>
    ctxFor(useStore.getState(), { kind: 'member', user: bob, server: 's', where: 'list' }, 'menu')
  const onMessage = () =>
    ctxFor(
      useStore.getState(),
      { kind: 'message', message: msg(3, { author: bob }), list: 'c1' },
      'menu'
    )
  const labels = () => menuItems(onRow()).map(i => i.label)
  for (const who of [
    { token: null, me: null, guest: false },
    { token: null, me: null, guest: true },
    { token: Secret.of('tok'), me: me('alice'), guest: false },
  ]) {
    useStore.setState(who)
    expect(a?.available(onRow())).toBe(false)
    expect(labels()).not.toContain('Remove backup phrase')
  }
  expect(await runAction('admin_remove_phrase', onRow())).toBe(false)
  expect(useStore.getState().activeDialog).toBe(null)
  useStore.setState({
    token: Secret.of('tok'),
    me: me('root', { is_site_admin: true }),
    guest: false,
  })
  expect(labels()).toContain('Remove backup phrase')
  expect(a?.available(onMessage())).toBe(true)
  expect(paletteCommands(paletteCtx(useStore.getState())).some(r => r.id === a?.id)).toBe(false)
  const self = ctxFor(
    useStore.getState(),
    { kind: 'member', user: user('root'), server: 's', where: 'list' },
    'menu'
  )
  expect(a?.available(self)).toBe(false)
  expect(await runAction('admin_remove_phrase', onRow())).toBe(true)
  await drain()
  expect(useStore.getState().activeDialog).toEqual({
    kind: 'remove_phrase_confirm',
    username: 'bob',
  })
})
