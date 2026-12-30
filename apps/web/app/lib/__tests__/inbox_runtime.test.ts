import { afterEach, describe, expect, test } from 'bun:test'
import { DEFAULT_VIEW, entryOf, type InboxEntry } from '../inbox'
import { defaults, inboxPreferences } from '../inbox/prefs'
import { textPost } from '../place/text_post'
import { me, msg, serverDetail, summary, textChannel, user } from './fixtures'
import { testClock } from './helpers/test_clock'
import { createPeerFixture } from './peer_fixture'
import { registerInboxAction } from '../plugins/inbox'
import { testAccount } from './test_account'
import type { AccountSession } from '../client/session'
import type { DmSummary } from '../types'

const armed = (account: AccountSession, action = 'send "I will review this."') => {
  const code = 'all\nkind mention reply\nthen\n' + action
  expect(account.mailbox.setRules([{ enabled: true, id: 'r1', name: 'Review', code }])).toBe(true)
}
const accounts: AccountSession[] = []
afterEach(() => {
  for (const account of accounts.splice(0))
    inboxPreferences.clear(account.conn, account.conn.origin, 'lee')
})

function hosted() {
  const clock = testClock()
  const account = testAccount('lee', 'https://mail.test')
  accounts.push(account)
  const { mailbox, store, deliveryLock } = account
  deliveryLock.holds = () => true
  deliveryLock.whenHolder = (_origin, _owner, run) => run()
  const adapter = account.inbox.instanceInbox
  const sent: unknown[] = []
  let item: InboxEntry = entryOf(adapter.id, {
    source: 'ping',
    id: 1,
    kind: 'mention',
    actor: user('alice'),
    created_at: 12,
    expires_at: null,
    unread: true,
    channel_name: 'general',
    scope: 'c7',
    server: 'team',
    server_name: 'Team',
    message_id: 42,
    thread_root_id: null,
    emoji: null,
    role: null,
    content: 'Hi',
    media_filename: null,
  })
  const message = msg(42, { channel_id: 7 })
  store.setState(s => ({
    me: me('lee', { servers: [summary('team')] }),
    guest: false,
    servers: {
      team: serverDetail('team', {
        channels: [{ ...textChannel(7), my_perms: (1n << 45n) - 1n }],
      }),
    },
    discoverChannels: async () => {},
    settings: { ...s.settings, threads: true },
    postText: async (...args) => {
      sent.push(args)
      return message
    },
  }))
  account.api.channelMessages = async () => [message]
  adapter.load = async () => ({ entries: [item], next: null })
  armed(account)
  return {
    account,
    mailbox,
    adapter,
    clock,
    sent,
    queue: mailbox.queue,
    replace: (change: Partial<InboxEntry>) => {
      item = { ...item, ...change }
    },
  }
}

describe('Account inbox automation', () => {
  test('only addressed live arrivals enqueue and an approval targets the original place', async () => {
    const { account, adapter, clock, sent, queue, mailbox } = hosted()
    await adapter.load(DEFAULT_VIEW, null)
    mailbox.hosted('ping', 2)
    await clock.pass(1000)
    expect(queue.get().pending).toEqual([])
    mailbox.hosted('ping', 1)
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(queue.get().pending).toHaveLength(1)
    account.store.setState({ view: { kind: 'dm', dmId: 3 } })
    expect(sent).toEqual([])
    await queue.approve(queue.get().pending[0].id, { repeat: false })
    expect(sent).toEqual([
      [{ kind: 'channel', server: 'team', channelId: 7 }, null, 'I will review this.', null],
    ])
  })

  test('an approved plugin receives only the match, and a replacement cannot inherit a review', async () => {
    const { account, mailbox, queue, clock } = hosted()
    const calls: string[] = []
    const install = () =>
      registerInboxAction(account, {
        plugin: 'calendar',
        action: 'remind',
        label: 'Remind me',
        allowed: () => true,
        notify: async event => {
          calls.push(event)
        },
      })
    const remove = install()
    armed(account, 'plugin calendar.remind')
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(calls).toEqual([])
    expect(queue.get().pending).toHaveLength(1)
    remove()
    const stop = install()
    await queue.approve(1, { repeat: false })
    expect(calls).toEqual([])
    expect(queue.get().recent[0].result).toBe('skipped')
    stop()
  })

  test('losing send permission cancels an open review without waiting for the panel', async () => {
    const { account, clock, queue, mailbox, sent } = hosted()
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(queue.get().pending).toHaveLength(1)
    account.store.setState({
      servers: { team: serverDetail('team', { channels: [{ ...textChannel(7), my_perms: 0n }] }) },
    })
    expect(queue.get().pending).toEqual([])
    await queue.approve(1, { repeat: true })
    expect(sent).toEqual([])
  })

  test('closing and reopening a DM cannot restore earlier temporary permissions', async () => {
    const { account, clock, mailbox, queue } = hosted()
    const dm = { id: 9, other: user('alice'), is_self: false, closed: false } as DmSummary
    account.store.setState({ dms: [dm] })
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    await queue.approve(1, { repeat: true })
    expect(queue.get().grants).toHaveLength(1)
    account.store.setState({ dms: [{ ...dm, closed: true }] })
    account.store.setState({ dms: [dm] })
    expect(queue.get().grants).toHaveLength(0)
  })

  test('a disappearing notification cannot leave a queued task or a delivery grant', async () => {
    const { account, clock, sent, queue, mailbox, replace } = hosted()
    armed(account, 'queue Read')
    replace({ expiresAtMs: account.time.now() + 60_000 })
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(queue.get().pending).toEqual([])
    expect(queue.get().grants).toEqual([])
    expect(sent).toEqual([])
  })

  test('read, changed or disappearing originals cannot trigger a delivery', async () => {
    for (const changed of ['read', 'missing', 'replaced', 'edited', 'timed']) {
      const { account, clock, sent, queue, mailbox, replace } = hosted()
      mailbox.hosted('ping', 1)
      await clock.pass(1000)
      if (changed === 'read') replace({ unread: false })
      else if (changed === 'timed')
        account.api.channelMessages = async () => [
          msg(42, { channel_id: 7, expires_at: 4_000_000_000 }),
        ]
      else if (changed === 'edited') replace({ edit: 'new-edit' })
      else if (changed === 'replaced') replace({ message: 'another' })
      else account.api.channelMessages = async () => []
      await queue.approve(1, { repeat: true })
      expect(queue.get().recent[0]?.result).toBe('skipped')
      expect(queue.get().grants).toEqual([])
      expect(sent).toEqual([])
    }
  })

  test('editing, streamer mode and ending a session invalidate outstanding approvals', async () => {
    const { account, clock, sent, queue, mailbox } = hosted()
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    const { id } = queue.get().pending[0]
    armed(account, 'queue Read')
    await queue.approve(id, { repeat: true })
    expect(sent).toEqual([])
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(queue.get().pending[0].action.kind).toBe('queue')
    account.store.setState({ streamer: true })
    expect(queue.get().pending).toEqual([])
    account.lifetime.endSession()
    expect(mailbox.get().prefs).toEqual(defaults())
  })

  test('a delayed storage event cannot authorize an old rule or erase another edit', async () => {
    const { account, clock, queue, mailbox, sent } = hosted()
    const { conn } = account
    const [rule] = mailbox.get().prefs.rules
    mailbox.hosted('ping', 1)
    await clock.pass(1000)
    expect(queue.get().pending).toHaveLength(1)
    const other = { ...defaults(), rules: [{ ...rule, enabled: false }] }
    expect(inboxPreferences.write(conn, other, conn.origin, 'lee')).toBe(true)
    await queue.approve(1, { repeat: true })
    expect(sent).toEqual([])
    expect(queue.get().grants).toEqual([])
    expect(mailbox.get().prefs).toEqual(other)
    expect(mailbox.saveRule({ ...rule, name: 'Changed' }, rule)).toBe(false)
    expect(inboxPreferences.read(conn, conn.origin, 'lee')).toEqual(other)
  })

  test('local reset cancels queued actions and clears only this owner’s settings', async () => {
    const { account, mailbox, clock, queue, sent } = hosted()
    const { conn } = account
    const second = { ...defaults(), antispam: true }
    inboxPreferences.write(conn, second, conn.origin, 'other')
    try {
      mailbox.hosted('ping', 1)
      await clock.pass(1000)
      expect(queue.get().pending).toHaveLength(1)
      expect(mailbox.clearLocal()).toBe(true)
      await queue.approve(1, { repeat: true })
      expect(sent).toEqual([])
      expect(queue.get().pending).toEqual([])
      expect(mailbox.get().prefs).toEqual(defaults())
      expect(inboxPreferences.read(conn, conn.origin, 'lee')).toEqual(defaults())
      expect(inboxPreferences.read(conn, conn.origin, 'other')).toEqual(second)
    } finally {
      inboxPreferences.clear(conn, conn.origin, 'other')
    }
  })

  test('a batch with one inaccessible row leaves the entire local selection alone', async () => {
    const { mailbox, adapter } = hosted()
    const [entry] = (await adapter.load(DEFAULT_VIEW, null)).entries
    const hidden = { ...entry, key: 'hidden', adapter: 'removed' }
    expect(mailbox.mark([entry, hidden], { folder: 'archive' })).toBe(false)
    expect(mailbox.get().prefs.marks).toEqual([])
    expect(mailbox.mark([entry], { folder: 'archive' })).toBe(true)
    expect(mailbox.get().prefs.marks[0].folder).toBe('archive')
  })

  for (const folder of ['spam', 'trash'] as const)
    test(
      'filing in ' + folder + ' revokes permissions while stars and sort leave reviews alone',
      async () => {
        const { mailbox, clock, queue, adapter } = hosted()
        mailbox.hosted('ping', 1)
        await clock.pass(1000)
        const [entry] = (await adapter.load(DEFAULT_VIEW, null)).entries
        expect(mailbox.mark(entry, { star: true })).toBe(true)
        expect(mailbox.setOrder('sender')).toBe(true)
        expect(queue.get().pending).toHaveLength(1)
        await queue.approve(1, { repeat: true })
        expect(queue.get().grants).toHaveLength(1)
        expect(mailbox.mark(entry, { folder })).toBe(true)
        expect(queue.get().grants).toHaveLength(0)
        expect(mailbox.get().prefs.marks[0]).toMatchObject({ star: true, folder })
      }
    )

  test('saved policies detach from an editor and invalid replacements preserve the previous policy', () => {
    const { mailbox } = hosted()
    const draft = { enabled: true, id: 'first', name: 'First', code: 'all\nkind reply\nthen\nstar' }
    expect(mailbox.setRules([draft])).toBe(true)
    draft.code = 'invalid'
    expect(mailbox.setRules([draft])).toBe(false)
    expect(mailbox.get().prefs.rules[0].code).toContain('star')
    expect(Object.isFrozen(mailbox.get().prefs.rules[0])).toBe(true)
  })

  test('DM timers cannot silently disappear in a hosted thread', () => {
    const { account } = hosted()
    const dm = { id: 4, other: user('alice'), is_self: false, closed: false } as DmSummary
    account.store.setState({ dms: [dm], dmTimers: { 'd:4': 300 } })
    const view = { kind: 'dm' as const, dmId: 4 }
    expect(textPost(account.store.getState(), view, null)?.timer).toBe(300)
    expect(textPost(account.store.getState(), view, 8)).toBeNull()
    account.store.setState({ blocked: { alice: true } as never })
    expect(textPost(account.store.getState(), view, null)).toBeNull()
  })

  test('a peer approval follows the addressed identity and thread, then fails closed on a block', async () => {
    const clock = testClock()
    const account = testAccount('lee', 'https://mail.test')
    accounts.push(account)
    const main = createPeerFixture(account, 'lee')
    const app = account.identities.add('second')
    const posted: [string, string][] = []
    account.store.setState(s => ({ settings: { ...s.settings, dm_threads: true } }))
    app.useP2p.setState({
      name: 'Second',
      me: 'mine',
      account: 'lee',
      enabled: true,
      reader: false,
      elsewhere: false,
      contacts: [
        {
          ik: 'peer',
          name: 'Pat',
          petname: null,
          profile: null,
          certs: [],
          revocations: [],
          state: 'mutual',
          ignored: false,
          intros: [],
          verified: false,
          verifiedAt: null,
          warning: null,
          notice: null,
          host: 'x',
          added: 0,
          lastSeen: null,
        },
      ],
      rooms: {
        dm: {
          id: 'dm',
          peer: 'peer',
          seq: 5,
          pings: 1,
          unread: 0,
          lastTs: 10,
          count: 1,
          bytes: 12,
          full: false,
          fullWhy: undefined,
          peerFull: false,
          gap: false,
        },
      },
    })
    let id = 'new'
    app.p2pPings.read = async () => ({
      list: [
        {
          id,
          at: clock.now(),
          seq: 5,
          room: 'dm',
          thread: 'root',
          ch: null,
          actor: 'peer',
          kind: 'mention',
          emoji: null,
          target: null,
          seen: false,
        },
      ],
      readSeq: new Map(),
    })
    app.p2pPings.text = async () => ({ content: 'Hi', media: null, mediaSpoiler: false })
    app.p2pPings.alive = async () => true
    app.p2pDm.post = async (key, text) => {
      posted.push([key, text])
      return 'ok'
    }
    armed(account)
    const queue = account.mailbox.queue
    account.mailbox.peer('second', id)
    await clock.pass(1000)
    expect(queue.get().pending[0].adapter).toBe('p2p:second')
    account.identities.show(main)
    await queue.approve(1, { repeat: false })
    expect(posted).toEqual([['dm#root', 'I will review this.']])
    await clock.pass(6000)
    id = 'another'
    account.mailbox.peer('second', id)
    await clock.pass(1000)
    app.useP2p.setState(s => ({
      contacts: s.contacts.map(c => ({ ...c, state: 'blocked' as const })),
    }))
    expect(queue.get().pending).toEqual([])
    await queue.approve(2, { repeat: false })
    expect(posted).toHaveLength(1)
  })
})
