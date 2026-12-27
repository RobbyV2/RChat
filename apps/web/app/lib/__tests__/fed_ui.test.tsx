import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FedDetail } from '../../components/admin/fed_detail'
import { FedKeyDialog } from '../../components/admin/fed_keys'
import { FedAttention, FedList, FedSection } from '../../components/admin/fed_list'
import { HostNotice } from '../../components/host_chip'
import { RemoteInviteCard } from '../../components/invite_card'
import { LetterComposer, LetterList } from '../../components/letters'
import { registerAppActions } from '../actions'
import { ctxFor, paletteCtx } from '../actions/ctx'
import { appliesTo, bindFedPanel } from '../actions/fed'
import { menuItems } from '../actions/menu'
import { actionById, isAvailable, runAction } from '../actions/registry'
import { ops, sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import { flush, ManualTime } from '../clock'
import { hostResults, hostRow, keyConfirmation, type HostKey, type HostRow } from '../fed/admin'
import { connections, hostConnection, remoteHosts, watchConnections } from '../fed/connections'
import { changeHost, hostPage, newHost } from '../fed/requests'
import { STATUS_TTL, type HostStatus } from '../fed/status'
import { auditKind, instanceAuditLine } from '../instance_audit'
import { parseInviteAt, remoteKey } from '../invite'
import { adminPath, parsePath } from '../view'
import { me } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { pagesOf, readyLoad } from './helpers/loads'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

beforeAll(registerAppActions)

const host = 'chat.b.test:8443'
const peer = (over: Partial<HostRow> = {}): HostRow => ({
  host,
  name: 'Beta',
  state: 'degraded',
  notice: host + " isn't answering. Next try at 01/15 09:00 UTC.",
  version: '0.8.1',
  last_contact: 1800000000,
  calls_in: 3,
  calls_out: 12,
  ours_old: false,
  allowed: false,
  keys: [],
  services: ['letters'],
  ...over,
})
const status = (reachable: boolean | null): HostStatus => ({
  host,
  name: 'Beta',
  reachable,
  services: { letters: !!reachable },
})
const noChange = () => {}

const signingKey = (
  kid: string,
  state: HostKey['state'],
  over: Partial<HostKey> = {}
): HostKey => ({
  kid,
  state,
  first_seen: 1800000000,
  last_seen: 1800000010,
  proven: state === 'current',
  call_key: state === 'current',
  was: null,
  retired_at: null,
  proven_hello_at: null,
  ...over,
})

test('adding a host preserves its non-default port and cannot add the local site or a URL', () => {
  expect(newHost(' CHAT.b.test:8443 ', 'a.test')).toBe(host)
  expect(newHost('chat.b.test:443', 'a.test')).toBe('chat.b.test')
  for (const input of [
    'a.test:443',
    'https://b.test',
    'b.test/path',
    'user@b.test',
    'b.test:0',
    '127.0.0.1',
  ])
    expect(() => newHost(input, 'a.test')).toThrow()
})

test('the first page carries the local key warning, even with no known hosts', async () => {
  const account = testAccount('alice')
  const warning = 'The local signing keys changed.'
  const initial = account.store.getInitialState()
  Object.assign(initial, {
    me: me('alice', { is_site_admin: true }),
    adminPage: { section: 'fed', item: null, row: 'add_instance' },
  })
  const notices: (string | null)[] = []
  answerOp(account.api, ops.fed_hosts, () => ({ items: [], next: null, key_notice: warning }))
  const fetch = (cursor: string | null, signal: AbortSignal) =>
    sendTo(
      account,
      hostPage(cursor, signal, text => notices.push(text))
    )
  await fetch(null, AbortSignal.abort())
  await fetch('first.test', new AbortController().signal)
  expect(notices).toEqual([])
  const page = await fetch(null, new AbortController().signal)
  expect(notices).toEqual([warning])
  const load = readyLoad({ ...pagesOf(page.items), keyNotice: notices[0] })
  const source = {
    get: () => load,
    subscribe: () => noChange,
    refresh: noChange,
    retry: noChange,
    change: noChange,
  }
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <FedSection load={load} source={source} />
      </AccountProvider>
    )
  const html = render()
  expect(html).toContain('role="alert"')
  expect(html).toContain(warning)
  expect(html).toContain('Instance host')
  expect(html).toContain('Add instance')
  expect(html).toContain('No other instances yet.')
  Object.assign(initial, { me: me('alice') })
  expect(render()).toBe('')
  answerOp(account.api, ops.fed_hosts, () => ({ items: [], next: null, key_notice: null }))
  await fetch(null, new AbortController().signal)
  expect(notices).toEqual([warning, null])
})

test('the key picker separates pending keys, retired keys and active call keys', () => {
  const now = 1_800_010_000
  testClock(now * 1000)
  const account = testAccount('alice')
  const keys = [
    signingKey('current_key', 'current'),
    signingKey('omitted_key', 'current', { call_key: false }),
    signingKey('previous_key', 'retired'),
    signingKey('seal_key', 'seal_only'),
    signingKey('returning_key', 'pending', {
      was: 'retired',
      retired_at: now - 7200,
      first_seen: now - 2,
    }),
    signingKey('recent_key', 'pending', { proven_hello_at: now - 1 }),
  ]
  const row = peer({ state: 'identity', keys })
  const picker = (action: 'trust' | 'distrust', kid?: string) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <FedKeyDialog
          row={row}
          action={action}
          kid={kid}
          submit={async () => {}}
          close={noChange}
        />
      </AccountProvider>
    )
  const trust = picker('trust', 'returning_key')
  expect(trust).toContain('Trust the new key of ' + host)
  expect(trust).toContain('Re-admit')
  expect(trust).toContain('Previously retired')
  expect(trust).toContain('Signed a checked Hello')
  expect(trust.indexOf('recent_key')).toBeLessThan(trust.indexOf('returning_key'))
  expect(trust).not.toContain('current_key')
  expect(trust).not.toContain('seal_key')
  const distrust = picker('distrust')
  expect(distrust).toContain('current_key')
  for (const id of ['omitted_key', 'previous_key', 'returning_key', 'seal_key', 'recent_key'])
    expect(distrust).not.toContain(id)
  expect(appliesTo('trust', row, {}, 'current_key')).toBe(false)
  expect(appliesTo('distrust', row, {}, 'returning_key')).toBe(false)
  expect(appliesTo('trust', row, { fed_allowlist: true })).toBe(false)
  expect(appliesTo('trust', row, { fed: false })).toBe(false)
  expect(appliesTo('trust', row, {}, 'recent_key')).toBe(true)
  expect(hostRow({ ...row, keys: [...keys, { ...keys[4], was: 'future' }] }).keys).toEqual(keys)
})

test('allow-list actions and key-specific menus recheck policy before running', async () => {
  const account = testAccount('alice')
  account.store.setState(s => ({
    me: me('alice', { is_site_admin: true }),
    adminPage: { section: 'fed', item: host, row: null },
    settings: { ...s.settings, fed: true, fed_allowlist: true },
  }))
  const row = peer({ keys: [signingKey('new', 'pending'), signingKey('now', 'current')] })
  const ctx = (kid?: string) =>
    ctxFor(account.store.getState(), { kind: 'fed_host', host, kid }, 'menu', account)
  const sent: string[] = []
  const off = bindFedPanel(account, {
    busy: false,
    rows: [row],
    apply: (_host, action) => sent.push(action),
    chooseKey: (_host, action, kid) => sent.push(action + ' ' + kid),
  })
  try {
    expect(isAvailable(actionById('fed.add')!, ctx())).toBe(true)
    expect(menuItems(ctx()).map(m => m.label)).toContain('Add to allow list')
    await runAction('fed.allow', ctx())
    row.allowed = true
    expect(menuItems(ctx('new')).map(m => m.label)).toEqual(['Trust new key'])
    expect(menuItems(ctx('now')).map(m => m.label)).toEqual(['Distrust key'])
    await runAction('fed.trust', ctx('new'))
    await runAction('fed.distrust', ctx('now'))
    await runAction('fed.unallow', ctx())
    expect(sent).toEqual(['allow', 'trust new', 'distrust now'])
    const confirm = account.store.getState().confirm!
    expect(confirm.body).toContain(host)
    account.store.setState(s => ({ settings: { ...s.settings, fed_allowlist: false } }))
    confirm.action('')
    expect(sent).toHaveLength(3)
    expect(menuItems(ctx()).map(m => m.label)).not.toContain('Remove from allow list')
  } finally {
    off()
  }
})

test('add and allow-list changes send no credentials and key changes bind one host and key', async () => {
  const account = testAccount('alice')
  account.store.setState({ showToast: noChange })
  let rows: HostRow[] = []
  const source = {
    change: (update: (items: HostRow[]) => HostRow[]) => {
      rows = update(rows)
    },
  }
  const sent: unknown[] = []
  answerOp(account.api, ops.fed_action, ({ path, body }) => {
    sent.push({ path, body })
    return peer({ allowed: body.action === 'allow' })
  })
  for (const action of ['add', 'allow', 'unallow'] as const) {
    await changeHost(account, source, host, action)
    expect(rows).toEqual([peer({ allowed: action === 'allow' })])
    expect(sent.at(-1)).toEqual({ path: { host }, body: { action } })
  }
  for (const action of ['trust', 'distrust'] as const) {
    const kid = action === 'trust' ? 'pending_key' : 'current_key'
    const reauth = { phrase: { nonce: 'example', sig: 'confirmation' } }
    await changeHost(account, source, host, { action, kid, reauth })
    expect(sent.at(-1)).toEqual({ path: { host }, body: { action, kid, reauth } })
    expect(keyConfirmation(action, host, kid)).toEqual({
      purpose: action === 'trust' ? 'fed_trust' : 'fed_distrust',
      context: host + '\n' + kid,
    })
  }
})

test('peers keep their port, notice and known services even after a protocol update', () => {
  expect(parsePath(adminPath('fed', host))).toEqual({ kind: 'admin', section: 'fed', item: host })
  expect(hostRow({ ...peer(), state: 'future', services: ['letters', 'apps'] })).toEqual(
    peer({ state: 'unknown' })
  )
  const upgrade = peer({ state: 'version', ours_old: true, host: 'older.b.test:8443' })
  const results = hostResults(
    [peer(), upgrade, peer({ host: 'elsewhere.test' })],
    '  B.TEST:8443 ',
    'letters',
    'attention'
  )
  expect(results.shown).toEqual([upgrade])
  expect(results.counts).toMatchObject({ all: 2, attention: 1, version: 1 })
  expect(hostResults([peer()], '', 'invites', 'all').shown).toEqual([])
})

test('admin rows show health, version gaps, localized notices, counts and the next page', () => {
  const pages = pagesOf(
    [
      peer(),
      peer({
        host: 'update.test',
        state: 'version',
        ours_old: true,
        notice: 'Requires letters 4.',
      }),
      peer({ host: 'wait.test', state: 'halted', notice: 'All incoming calls halted.' }),
    ],
    noChange
  )
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('alice')}>
      <FedAttention load={readyLoad(pages)} />
      <FedList pages={pages} host={null} source={{ change: noChange }} />
    </AccountProvider>
  )
  for (const text of [
    'aria-label="2 instances need attention among loaded hosts"',
    'Needs attention 2',
    'Search hosts',
    'All services',
    'Load more instances',
    'data-long-press',
    'Beta',
    'Degraded',
    'Local update needed',
    'Requires letters 4.',
    'All incoming calls halted.',
    'RChat 0.8.1',
    'Last contact',
    '3 in / 12 out',
    'Next try at',
  ])
    expect(html).toContain(text)
  expect(html).not.toContain(' UTC')
  expect(html.indexOf('update.test')).toBeLessThan(html.indexOf(host))
  expect(html).toMatch(/class="streamer[^"]*">chat\.b\.test:8443</)
})

test('detail shows advertised services separately from availability and only applicable controls', () => {
  const admin = testAccount('alice')
  const render = (row: HostRow) =>
    renderToStaticMarkup(
      <AccountProvider session={admin}>
        <FedDetail row={row} busy={false} />
      </AccountProvider>
    )
  const html = render(peer({ notice: 'First line\nDetails from the admin API.' }))
  for (const label of [
    'Details from the admin API.',
    'Offered by them',
    'From here',
    'Letters',
    'Invites',
    'Retry instance now',
    'Block instance',
    'Block calls from instance',
    'Copy host',
    'Open its site',
  ])
    expect(html).toContain(label)
  expect(html).not.toContain('Unblock instance')
  const blocked = render(peer({ state: 'blocked' }))
  expect(blocked).toContain('Unblock instance')
  expect(blocked).not.toContain('Retry instance now')
  expect(render(peer({ state: 'identity' }))).not.toContain('Retry instance now')
})

test('menu, palette and confirmations respect the active admin and recheck the selected host', async () => {
  const account = testAccount('alice')
  const other = testAccount('bob')
  const place = { section: 'fed' as const, item: host, row: null }
  const ctx = () => ctxFor(account.store.getState(), { kind: 'fed_host', host }, 'menu', account)
  const palette = () => paletteCtx(account.store.getState(), account)
  const open = actionById('admin.fed')!
  const applied: string[] = []
  const off = bindFedPanel(account, {
    rows: [peer()],
    busy: false,
    chooseKey: noChange,
    apply: (h, id) => applied.push(id + ' ' + h),
  })
  try {
    expect(isAvailable(open, palette())).toBe(false)
    expect(menuItems(ctx())).toEqual([])
    account.store.setState({ me: me('alice', { is_site_admin: true }), adminPage: place })
    other.store.setState({ me: me('bob', { is_site_admin: true }), adminPage: place })
    expect(isAvailable(open, palette())).toBe(true)
    expect(isAvailable(actionById('fed.retry')!, palette())).toBe(true)
    expect(isAvailable(actionById('fed.retry')!, paletteCtx(other.store.getState(), other))).toBe(
      false
    )
    const menu = menuItems(ctx())
    expect(menu.map(item => item.label)).toContain('Block calls from instance')
    await runAction('fed.retry', ctx())
    expect(applied).toEqual(['retry ' + host])
    await runAction('fed.block_in', ctx())
    const confirm = account.store.getState().confirm!
    expect(confirm.body).toContain(host)
    expect(applied).toHaveLength(1)
    confirm.action('')
    expect(applied).toEqual(['retry ' + host, 'block_in ' + host])
    await runAction('fed.block', ctx())
    account.store.setState({ me: me('alice') })
    account.store.getState().confirm!.action('')
    expect(applied).toHaveLength(2)
    expect(menuItems(ctx())).toEqual([])
  } finally {
    off()
  }
})

test('the audit identifies the host and distinguishes an inbound block', () => {
  const entry = { id: 2, at: 123, actor: 'alice', action: 'fed.block_in', target: host, detail: {} }
  expect(auditKind(entry.action)).toBe('fed')
  const parts = instanceAuditLine(entry)
  expect(parts.map(part => part.text).join('')).toBe('alice blocked calls from ' + host)
  expect(parts.at(-1)).toEqual({ text: host, name: true })
})

test('paging and changes use the owning account, preserve other rows and reject stale responses', async () => {
  const account = testAccount('alice')
  const other = peer({ host: 'other.test' })
  const blocked = peer({ state: 'blocked' })
  let rows = [other, peer()]
  const source = {
    change: (update: (items: HostRow[]) => HostRow[]) => {
      rows = update(rows)
    },
  }
  const requests: unknown[] = []
  const pending = Promise.withResolvers<HostRow>()
  account.api.call = (async (
    _op: unknown,
    args: { query?: unknown; path?: unknown; body?: unknown }
  ) => {
    if (args.query) {
      requests.push(args.query)
      return { items: [peer()], next: host }
    }
    requests.push({ path: args.path, body: args.body })
    return requests.length === 2 ? blocked : pending.promise
  }) as typeof account.api.call
  account.store.setState({ showToast: noChange })
  const first = await sendTo(account, hostPage(other.host, new AbortController().signal))
  expect(first).toEqual({ items: [peer()], next: host })
  await changeHost(account, source, host, 'block')
  expect(rows).toEqual([other, blocked])
  const late = changeHost(account, source, host, 'unblock')
  account.store.resetSessionCaches()
  pending.resolve(peer())
  await late
  expect(rows).toEqual([other, blocked])
  expect(requests).toEqual([
    { cursor: other.host },
    { path: { host }, body: { action: 'block' } },
    { path: { host }, body: { action: 'unblock' } },
  ])
})

test('readers see only the reachability hint, even when an answer contains private extra fields', () => {
  const render = (reachable: boolean | null) => {
    const answer = { ...status(reachable), notice: 'private reason', state: 'identity' }
    return renderToStaticMarkup(
      <>
        <HostNotice status={answer} context="letters" />
        <HostNotice status={answer} context="invite" />
      </>
    )
  }
  expect(render(null)).toBe('')
  expect(render(true)).toBe('')
  const html = render(false)
  expect(html).toContain('bg-status-yellow')
  expect(html).toContain('aria-label="' + host + ' can&#x27;t be reached from here right now."')
  expect(html).toContain('Letters wait up to 7 days.')
  expect(html).toContain('Preview not available from here.')
  expect(html).not.toContain('private reason')
  expect(html).not.toContain('identity')
})

test('a preview request for the server cannot send another invite’s password', async () => {
  const account = testAccount('alice')
  const initial = account.store.getInitialState()
  Object.assign(initial, { settings: { ...initial.settings, asset_previews: true } })
  const invite = parseInviteAt(
    'https://' + host + '/invite/club/#password=unshared',
    account.conn.origin
  )!
  account.invites.requestPreview(remoteKey(invite))
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RemoteInviteCard invite={invite} />
      </AccountProvider>
    )
  const before = render()
  expect(before).toContain('This link has a password.')
  expect(before).toContain('Load preview')
  expect(before).not.toContain('unshared')
  account.api.call = (async () => status(false)) as typeof account.api.call
  const stop = connections(account).host(host).subscribe(noChange)
  await flush()
  stop()
  const closed = render()
  expect(closed).toContain('Preview not available from here.')
  expect(closed).not.toContain('Load preview')
  expect(closed).not.toContain('unshared')
})

test('watchers share a lookup, respect the original expiry and ignore late replies after invalidation', async () => {
  const clock = new ManualTime()
  const lifetime = new AbortController()
  const pending = Promise.withResolvers<HostStatus>()
  let calls = 0
  const book = watchConnections(clock, lifetime.signal, async () => {
    calls++
    return calls === 2 ? pending.promise : status(calls !== 1)
  })
  const a = book.host(host)
  const b = book.host(host)
  const offA = a.subscribe(() => {})
  const offB = b.subscribe(() => {})
  await flush()
  expect(calls).toBe(1)
  expect(a.get()?.reachable).toBe(false)
  offA()
  offB()
  expect(clock.pending).toBe(0)
  clock.advance(STATUS_TTL - 1)
  const stop = b.subscribe(noChange)
  expect(calls).toBe(1)
  clock.advance(1)
  expect(calls).toBe(2)
  book.outbox({ host })
  await flush()
  expect(calls).toBe(3)
  pending.resolve(status(false))
  await flush()
  expect(b.get()?.reachable).toBe(true)
  book.outbox({ host, reachable: false })
  expect(b.get()?.reachable).toBe(false)
  lifetime.abort()
  expect(a.get()).toBeNull()
  expect(clock.pending).toBe(0)
  stop()
})

test('Letters consult only distinct remote hosts, per session, and never gate the send button', async () => {
  const home = 'a.test'
  const account = testAccount('alice', 'https://' + home)
  const other = testAccount('alice', 'https://c.test')
  const to = ['local', 'me@a.test', 'one@' + host, 'two@' + host]
  expect(remoteHosts(to, home)).toEqual([host])
  expect(hostConnection(account, home, home).get()).toBeNull()
  const requests: unknown[] = []
  account.api.call = (async (_op: unknown, args: { path: unknown }) => {
    requests.push(args.path)
    return status(false)
  }) as typeof account.api.call
  const connection = hostConnection(account, host, home)
  const stop = connection.subscribe(noChange)
  await flush()
  stop()
  expect(requests).toEqual([{ host }])
  expect(connections(other).host(host).get()).toBeNull()
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <LetterComposer
        account="alice"
        home={home}
        storage={account.handoff}
        draftId="test"
        initial={{ to }}
        onSend={async () => {}}
      />
      <LetterList
        rows={[{ cid: 'one', subject: 'Hi', people: to, snippet: '', unread: false, lastAt: 1 }]}
        onOpen={noChange}
      />
    </AccountProvider>
  )
  expect(html.match(/Letters wait up to 7 days\./g)).toHaveLength(1)
  expect(html.match(/bg-status-yellow/g)).toHaveLength(3)
  expect(html).toMatch(/<button type="submit"[^>]*>/)
  account.store.resetSessionCaches()
  expect(connections(account).host(host).get()).toBeNull()
})
