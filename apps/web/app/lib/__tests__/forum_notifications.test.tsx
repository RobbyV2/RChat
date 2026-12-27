import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InboxPanel } from '../../components/inbox'
import { AccountProvider } from '../client/react'
import { ops } from '../api/gen'
import { DEFAULT_VIEW, entryOf, FOLLOWS_INBOX, type InboxAdapter } from '../inbox'
import { inboxLoads } from '../inbox_list'
import { classify, clearFilter, placeKey, select, senderKey } from '../inbox/mailbox'
import { defaults } from '../inbox/prefs'
import {
  EMPTY_NOTIFY,
  messageAlert,
  notifyValue,
  parseNotify,
  pingToast,
  resolve,
  setLevel,
  setMute,
  type NotifyScope,
} from '../notify'
import { applyHosted, hostedRules } from '../push_rules'
import { ChannelPermBit, type InboxItem, type InstanceInfo } from '../types'
import { me, serverDetail, summary, textChannel, user } from './fixtures'
import { flush, testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const forum: NotifyScope = { kind: 'channel', id: 4, server: 's' }

test('New posts alerts for openings only, respects mutes and keeps direct mentions', () => {
  const prefs = setLevel(EMPTY_NOTIFY, forum, 'new_posts')
  const restored = parseNotify(notifyValue(prefs))
  const rule = resolve(restored, forum, 1)
  expect(messageAlert(rule, false)).toBe(true)
  expect(messageAlert(rule, true)).toBe(false)
  expect(messageAlert(rule, false, true)).toBe(false)
  expect(messageAlert(rule, false, false)).toBe(false)
  expect(pingToast(rule)).toBe(true)
  expect(messageAlert(resolve(setMute(restored, forum, 'forever'), forum, 1), false)).toBe(false)
  const shared = hostedRules(restored)
  expect(shared.channels['4'].level).toBe('mentions')
  expect(resolve(applyHosted(restored, shared, 1), forum, 1)).toEqual(rule)
  const all = resolve(setLevel(restored, forum, 'all'), forum, 1)
  expect(messageAlert(all, false, true)).toBe(true)
  expect(messageAlert(all, false, false)).toBe(false)
})

const notice: InboxItem = {
  source: 'follow',
  kind: 'following',
  id: 20,
  thread_root_id: 20,
  message_id: 25,
  new_replies: 3,
  actor: user('author'),
  content: 'Opening hours',
  channel_name: 'help',
  server: 's',
  server_name: 'Server',
  scope: 'c4',
  unread: true,
  created_at: 100,
  expires_at: null,
  emoji: null,
  role: null,
  media_filename: null,
}

test('Following and Events filter independently and still respect folder and text filters', () => {
  const follow = entryOf(FOLLOWS_INBOX, notice)
  const event = entryOf('instance', {
    ...notice,
    source: 'event',
    kind: 'event_moved',
    thread_root_id: null,
    message_id: null,
  })
  expect(senderKey(follow)).toBe(senderKey(event))
  expect(placeKey(follow)).toBe(placeKey(event))
  const letters = classify([follow, event], defaults(), () => true)
  expect(
    select(letters, 'inbox', { ...clearFilter(), kind: 'following' }, 'recent').map(l => l.entry)
  ).toEqual([follow])
  expect(
    select(letters, 'inbox', { ...clearFilter(), kind: 'events' }, 'recent').map(l => l.entry)
  ).toEqual([event])
  expect(select(letters, 'archive', { ...clearFilter(), kind: 'following' }, 'recent')).toEqual([])
  expect(
    select(letters, 'inbox', { ...clearFilter(), kind: 'following', search: 'absent' }, 'recent')
  ).toEqual([])
  expect(follow.newReplies).toBe(3)
})

test('the real inbox loads opt-in rows, opens the exact reply, and batches only visible threads', async () => {
  const clock = testClock()
  const account = testAccount('reader')
  const { inbox, store } = account
  const instance = { features: { thread_follows: true } } as InstanceInfo
  const queries: unknown[] = []
  const marks: unknown[] = []
  const opened: unknown[] = []
  account.api.call = (async (op: { path: string }, args: { query?: { server?: string } }) => {
    if (op === ops.list_inbox) {
      queries.push(args.query)
      return { items: [notice], next: null, until: null }
    }
    if (args.query?.server)
      return {
        items: [{ root_id: 20, channel_id: 4, server: 's', level: 'all', unread: true }],
        next: null,
      }
    return { count: 1, latest_at: 100 }
  }) as typeof account.api.call
  account.api.postRead = async (scope, last_read, _keepalive, until) => {
    marks.push({ scope, last_read, until })
    return { scope, last_read }
  }
  account.api.postReadBatch = async scopes => {
    marks.push(scopes)
    return { ok: true }
  }
  const rights = (bits: bigint) => ({
    s: serverDetail('s', { channels: [{ ...textChannel(4), kind: 'forum', my_perms: bits }] }),
  })
  const data = {
    instance,
    me: me('reader', { servers: [summary('s')] }),
    servers: rights(ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory),
    discoverChannels: async () => {},
  }
  Object.assign(store.getInitialState(), data)
  store.setState({
    ...data,
    openPing: async ping => {
      opened.push(ping)
    },
  })
  const adapter = inbox.adapterOf(FOLLOWS_INBOX)!
  expect(adapter).toBeDefined()
  await clock.pass(400)
  expect(inbox.follows.level('s', 20)).toBe('all')
  expect(inbox.adapterCounts()).toBe(1)
  inbox.follows.changed('s', 20, 'mentions')
  expect(inbox.follows.level('s', 20)).toBe('mentions')
  inbox.follows.changed('s', 20, 'all')
  expect(inbox.follows.level('s', 20)).toBe('all')
  const view = { ...DEFAULT_VIEW, kind: 'following' as const }
  const { entries } = await adapter.load(view, null)
  await adapter.load({ ...view, unread: false }, 'cursor')
  expect(queries).toMatchObject([
    { kind: 'following', include: 'follows', unread: true, cursor: null, limit: 50 },
    { kind: 'following', include: 'follows', unread: false, cursor: 'cursor', limit: 50 },
  ])
  expect(entries[0].newReplies).toBe(3)
  await adapter.open(entries[0])
  expect(opened).toMatchObject([{ message_id: 25, thread_root_id: 20, scope: 'c4' }])
  await adapter.markRead(entries[0])
  await adapter.markAll(view, entries)
  expect(marks).toEqual([{ scope: 't20', last_read: 25, until: 0 }, ['t20']])
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <InboxPanel />
    </AccountProvider>
  )
  expect(html).toContain('Notification kinds')
  for (const text of ['Following', 'Events', 'Letters']) expect(html).toContain(text)
  store.setState({ servers: rights(0n) })
  expect(adapter.canList?.(entries[0])).toBe(false)
  await expect(adapter.markRead(entries[0])).rejects.toThrow()
})

test('marking All kinds does not advance thread watermarks, while Following marks listed roots', async () => {
  const clock = testClock()
  const marked: string[] = []
  const source = (id: string): InboxAdapter => ({
    id,
    load: async () => ({
      entries: [
        entryOf(
          id,
          id === FOLLOWS_INBOX
            ? notice
            : {
                ...notice,
                source: 'ping',
                kind: 'mention',
              }
        ),
      ],
      next: null,
    }),
    markRead: async () => {},
    markAll: async () => {
      marked.push(id)
    },
    open: () => {},
  })
  const follows = source(FOLLOWS_INBOX)
  const mixed = inboxLoads(clock, [source('instance'), follows], DEFAULT_VIEW, () => true)
  const off = mixed.start()
  await flush()
  mixed.readAll()
  await flush()
  expect(marked).toEqual(['instance'])
  off()
  const chip = inboxLoads(clock, [follows], { ...DEFAULT_VIEW, kind: 'following' }, () => true)
  const stop = chip.start()
  await flush()
  chip.readAll()
  await flush()
  expect(marked).toEqual(['instance', FOLLOWS_INBOX])
  stop()
})
