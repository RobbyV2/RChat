import { beforeEach, expect, test } from 'bun:test'
import { globalActions, goActions } from '../actions/global'
import { placeActions } from '../actions/place'
import { defineAction, isolateActions } from '../actions/registry'
import { settingsActions } from '../actions/settings'
import type { Action } from '../actions/types'
import { client } from '../client/client'
import { createPaletteChanges } from '../client/palette_accounts'
import { endpointsFrom } from '../instances'
import { notAName } from '../names'
import { parseOpenApi } from '../openapi'
import { buildSections, flatItems, type ResultCtx } from '../palette_results'
import { closePalette, openPalette } from '../palette_store'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { drain, me, serverDetail, textChannel } from './fixtures'
import { own } from './helpers/fixture'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

beforeEach(() => {
  own(isolateActions(), restore => restore())
})

function session() {
  const account = testAccount('alex')
  const { store } = account
  store.setState(s => ({
    token: Secret.of('fixture'),
    home: true,
    settingsLoaded: true,
    settings: { ...s.settings, profile_posts: true, social_feed: true },
  }))
  const ctx: ResultCtx = {
    usage: {},
    now: 1,
    index: null,
    visible: () => true,
    ops: null,
    history: [],
    recents: [],
    mask: text => text,
  }
  const sections = (query: string, contentOnly = false) =>
    buildSections(store.getState(), query, ctx, account, contentOnly)
  const rows = (query: string) => flatItems(sections(query))
  const ids = (query: string) => rows(query).map(row => row.id)
  return { account, store, ctx, sections, rows, ids }
}

function destinations() {
  const ids = [
    'start_dm',
    'switch_account',
    'manage_accounts',
    'settings_settings',
    'settings_general',
    'settings_privacy',
    'streamer',
    'settings_social',
    'settings_profile',
    'settings_palette',
  ]
  for (const a of [
    ...goActions,
    ...[...globalActions, ...settingsActions].filter(a => ids.includes(a.id)),
  ])
    defineAction(a)
}

test('plain text and > find mail, compose, feed, settings and account commands without duplicate targets', () => {
  destinations()
  const { ctx, store, ids } = session()
  store.setState({
    servers: {
      club: serverDetail('club', {
        channels: [
          { ...textChannel(7), name: 'mailing-list' },
          { ...textChannel(8), name: 'compose-mail' },
        ],
      }),
    },
  })
  ctx.usage = { manage_accounts: { n: 1000000, at: 1 }, streamer: { n: 1000000, at: 1 } }
  for (const [query, first] of [
    ['mail', 'letters'],
    ['Drafts', 'letters'],
    ['Open Letters', 'letters'],
    ['Compose', 'new_letter'],
    ['compose   mail', 'new_letter'],
    ['new email', 'new_letter'],
    ['inbox', 'inbox'],
    ['feed', 'feed'],
    ['settings', 'settings_settings'],
    ['privacy', 'settings_privacy'],
    ['keyboard settings', 'settings_general'],
    ['account settings', 'settings_profile'],
    ['command search', 'settings_palette'],
    ['mastodon', 'settings_social'],
    ['feed settings', 'settings_social'],
    ['switch instance', 'switch_account'],
  ]) {
    for (const prefix of ['', '> ']) {
      const list = ids(prefix + query)
      expect([prefix + query, list[0]]).toEqual([prefix + query, first])
      expect(new Set(list).size).toBe(list.length)
    }
  }
  expect(ids('#mail')[0]).toBe('channel_7')
  expect(ids('>compose unknownterm')).toEqual([])
})

test('suggestions respect usage, guest, account and streamer gates', () => {
  destinations()
  const { sections, ctx, store, rows, ids } = session()
  expect(ids('').slice(0, 3)).toEqual(['letters', 'new_letter', 'feed'])
  ctx.usage = { letters: { n: 8, at: 1 } }
  expect(sections('')[0].label).toBe('Frequent commands')
  expect(ids('').filter(id => id === 'letters')).toHaveLength(1)
  const mail = rows('mail')[0]
  expect(mail.available?.()).toBe(true)
  store.setState({ streamer: true })
  expect(mail.available?.()).toBe(false)
  expect(ids('')).not.toContain('letters')
  expect(ids('>compose')).not.toContain('new_letter')
  expect(ids('>feed')).not.toContain('feed')
  store.setState({ streamer: false, guest: true, me: null, token: null })
  expect(ids('>')).not.toContain('settings_social')
  expect(ids('>')).not.toContain('letters')
  expect(ids('>')).not.toContain('new_letter')
  expect(ids('>')).toContain('settings_general')
})

test('narrow lookups skip command expansion and background owners never supply action or console rows', () => {
  const { sections } = session()
  let visits = 0
  defineAction({
    id: 'tap',
    scope: 'global',
    title: 'Tap',
    available: () => {
      visits++
      return true
    },
    run: () => {},
  })
  for (const query of ['#general', '@alex', '?']) sections(query)
  for (const query of ['>', '/', '?', 'tap']) expect(sections(query, true)).toEqual([])
  expect(visits).toBe(0)
  expect(flatItems(sections('>tap'))[0].id).toBe('tap')
  expect(visits).toBe(1)
})

test('typed commands validate their argument before Enter, including in > mode', async () => {
  destinations()
  const { store, sections, rows } = session()
  const people: string[] = []
  store.setState({
    startDm: async name => {
      people.push(name)
    },
  })
  for (const prefix of ['', '> ']) {
    const parsed = sections(prefix + 'dm @Lee')[0]
    expect(parsed.label).toBe('Run')
    expect(parsed.items[0].item.arg).toBeUndefined()
    await parsed.items[0].item.run()
    expect(sections(prefix + 'dm bob,lee').some(s => s.label === 'Run')).toBe(false)
  }
  expect(people).toEqual(['lee', 'lee'])
  const stale = rows('>dm @Lee')[0]
  store.setState({ me: null, guest: true })
  expect(stale.available?.()).toBe(false)
  await stale.run()
  expect(people).toEqual(['lee', 'lee'])
})

test('jump to date keeps its date check and cannot run against a different channel', async () => {
  const { store, rows } = session()
  store.setState({
    view: { kind: 'channel', server: 'club', channelId: 7 },
    servers: { club: serverDetail('club', { channels: [textChannel(7), textChannel(8)] }) },
  })
  const dates: string[] = []
  defineAction({
    ...placeActions.find(a => a.id === 'jump_date')!,
    run: (_ctx, args) => {
      dates.push(args.value)
    },
  })
  const jump = rows('>jump date')[0]
  expect(jump.arg?.check?.('yesterday')).toBeTruthy()
  await jump.run('yesterday')
  await jump.run('2026-12-25')
  store.setState({ view: { kind: 'channel', server: 'club', channelId: 8 } })
  await jump.run('2026-12-26')
  expect(dates).toEqual(['2026-12-25'])
})

test('a saved request and its help link cannot reopen a console in a different session', () => {
  const { account, store, ctx, rows, ids } = session()
  ctx.ops = parseOpenApi({
    paths: { '/api/me': { get: { operationId: 'me', summary: 'Read account' } } },
  })
  ctx.history = [
    {
      op: 'me',
      method: 'GET',
      path: '/api/me',
      status: 200,
      at: 1,
      values: { params: {}, body: '' },
    },
  ]
  openPalette('/', account)
  try {
    const saved = rows('/').find(item => item.id === 'apihistory_0')!
    const help = rows('?').find(item => item.id === 'help_api')!
    expect(saved.available?.()).toBe(true)
    store.setState({ authExpired: true })
    expect(saved.available?.()).toBe(false)
    expect(help.available?.()).toBe(false)
    saved.run()
    help.run()
    expect(client.palette.store.getState().view).toEqual({ kind: 'list' })
    expect(ids('/')).toEqual([])
    expect(ids('?')).not.toContain('help_api')
  } finally {
    closePalette()
  }
})

test('an open argument stays bound to its original channel, session, instance and palette actor', async () => {
  const { account, store, rows } = session()
  const other = testAccount('alex', 'https://other.test')
  const calls: string[] = []
  defineAction({
    id: 'choose',
    title: 'Choose',
    scope: 'channel',
    available: ctx => !!ctx.channel,
    args: [{ name: 'value', kind: 'text', prompt: 'Pick' }],
    run: (ctx, args) => {
      calls.push(ctx.list + ' ' + args.value)
    },
  })
  const here = { kind: 'channel' as const, server: 'club', channelId: 7 }
  store.setState({
    servers: { club: serverDetail('club', { channels: [textChannel(7), textChannel(8)] }) },
    view: here,
    home: false,
  })
  const choose = () => rows('>choose')[0]
  const row = choose()
  await row.run('original')
  store.setState({ view: { ...here, channelId: 8 } })
  expect(row.available?.()).toBe(false)
  await row.run('stale')
  const token = choose()
  store.setState({ token: Secret.of('replacement') })
  expect(token.available?.()).toBe(false)
  await token.run('stale')
  const actor = choose()
  openPalette('>', other)
  try {
    expect(actor.available?.()).toBe(false)
    await actor.run('stale')
  } finally {
    closePalette()
  }
  const origin = choose()
  account.conn.retarget(endpointsFrom('https://new.test', null), null, false)
  expect(origin.available?.()).toBe(false)
  await origin.run('stale')
  expect(calls).toEqual(['c7 original'])
})

test('rows reject replacement actions, removed expansion entries and changed choice lists', async () => {
  const { rows } = session()
  const calls: string[] = []
  const action: Action = {
    id: 'tap',
    title: 'Tap',
    scope: 'global',
    available: () => true,
    run: () => {
      calls.push('tap')
    },
  }
  const off = defineAction(action)
  const stale = rows('>tap')[0]
  off()
  defineAction({ ...action })
  expect(stale.available?.()).toBe(false)
  await stale.run()

  let list = ['one', 'two']
  defineAction({
    ...action,
    id: 'entries',
    expand: () => list.map(key => ({ key, label: notAName(key) })),
  })
  defineAction({
    ...action,
    id: 'choices',
    title: 'Pick',
    args: [
      {
        kind: 'choice',
        name: 'item',
        prompt: 'Pick',
        choices: () => list.map(value => ({ value, label: notAName(value) })),
      },
    ],
  })
  const one = rows('>one')[0]
  const pick = rows('>pick')[0]
  list = ['two']
  expect(one.available?.()).toBe(false)
  await one.run()
  await pick.run('one')
  expect(calls).toEqual([])
  await pick.run('two')
  expect(calls).toEqual(['tap'])
  list = []
  expect(pick.available?.()).toBe(false)
})

test('switching peer channels or identity keys invalidates the previous place', async () => {
  const { account, rows } = session()
  const peer = createPeerFixture(account, 'alex')
  const server = { room: 'lobby', ch: 'one' }
  peer.useP2p.setState({ account: 'alex', ik: 'first', server })
  let calls = 0
  defineAction({
    id: 'test_place',
    title: 'Current place',
    scope: 'p2p',
    available: () => true,
    run: () => {
      calls++
    },
  })
  const row = rows('>')[0]
  expect(row.available?.()).toBe(true)
  peer.useP2p.setState({ server: { room: 'lobby', ch: 'two' } })
  expect(row.available?.()).toBe(false)
  await row.run()
  peer.useP2p.setState({ server, ik: 'next' })
  expect(row.available?.()).toBe(false)
  await row.run()
  expect(calls).toBe(0)
})

test('only the invoking account watches social permissions, once per open palette', async () => {
  const { account, store } = session()
  const other = testAccount('lee', 'https://elsewhere.test')
  const previous = client.shown()
  own(previous, shown => client.show(shown, 'none'))
  client.show(account, 'none')
  let starts = 0,
    readers = 0
  for (const a of [account, other]) {
    const access = socialAccess(a)
    own(access.subscribe, subscribe => {
      access.subscribe = subscribe
    })
    access.subscribe = () => {
      expect(a).toBe(account)
      starts++
      readers++
      return () => {
        readers--
      }
    }
  }
  const source = createPaletteChanges(account)
  const stop = source.subscribe(() => {})
  try {
    expect(readers).toBe(1)
    store.setState({ me: me('alex') })
    await drain()
    expect(starts).toBe(1)
    store.setState({ streamer: true })
    expect(readers).toBe(0)
    store.setState({ streamer: false })
    expect(readers).toBe(1)
    client.show(other, 'none')
    await drain()
    expect(readers).toBe(0)
  } finally {
    stop()
  }
  expect(readers).toBe(0)
})
