import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { ops, type RoomEventPage } from '../api/gen'
import { downloadSchedule } from '../offline/room_events'
import { eraseDownloads, openDownloads } from '../platform/web_downloads'
import type { OfflineOwner } from '../platform/offline_store'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const target = { scope: 'c:4', server: 'town', label: 'Hall', sensitive: false } as const
const who = (patch: Partial<OfflineOwner> = {}): OfflineOwner => ({
  origin: 'https://one.example',
  username: 'ann',
  instance: 'one',
  device: 'personal',
  signal: new AbortController().signal,
  shared: false,
  ...patch,
})

const page = (title: string): RoomEventPage => ({
  next: null,
  manageable: [4],
  events: [
    {
      id: 7,
      channel_id: 4,
      server: 'town',
      status: 'scheduled',
      title,
      description: 'Personal reminder',
      starts_at: 18_000,
      ends_at: null,
      started_at: null,
      created_by: 'host',
      created_at: 9000,
      interested: 3,
      mine: true,
      can_manage: true,
    },
  ],
})

test('the same event id remains isolated across login, origin, installation and device', async () => {
  const owners = [
    who(),
    who({ username: 'bob' }),
    who({ origin: 'https://two.example' }),
    who({ instance: 'replacement' }),
    who({ device: 'work' }),
  ]
  try {
    for (const [index, owner] of owners.entries()) {
      const account = testAccount(owner.username, owner.origin)
      const store = await openDownloads(owner)
      try {
        expect(await store.get(target.scope)).toBeNull()
        answerOp(account.api, ops.channel_events, () => page('Local ' + index))
        const d = await store.start(target, 6, 0, null)
        const schedule = await downloadSchedule(account, 'town', 4, owner.signal, async () => {})
        await store.saveSchedule(d, schedule, 7, owner.signal)
      } finally {
        store.close()
      }
    }
    await eraseDownloads(owners[0])
    for (const [index, owner] of owners.entries()) {
      const store = await openDownloads(owner)
      try {
        const d = await store.get(target.scope)
        if (index === 0) expect(d).toBeNull()
        else expect(d?.saved?.schedule?.events.map(e => e.title)).toEqual(['Local ' + index])
      } finally {
        store.close()
      }
    }
  } finally {
    for (const owner of owners) await eraseDownloads(owner)
  }
})

test('a late schedule cannot cross a session change or overwrite another account', async () => {
  const account = testAccount('ann', 'https://paused.example')
  const owner = who({ origin: account.conn.origin, signal: account.lifetime.sessionMark() })
  const next = who({ origin: owner.origin, username: 'bob' })
  const first = await openDownloads(owner)
  const second = await openDownloads(next)
  const delayed = Promise.withResolvers<RoomEventPage>()
  const requested = Promise.withResolvers<void>()
  try {
    answerOp(account.api, ops.channel_events, () => {
      requested.resolve()
      return delayed.promise
    })
    const d = await first.start(target, 1, 0, null)
    const loading = downloadSchedule(account, 'town', 4, owner.signal, async () => {})
    await requested.promise
    account.lifetime.endSession()
    delayed.resolve(page('Private'))
    await expect(loading).rejects.toThrow()
    await expect(first.get(target.scope)).rejects.toThrow()
    await expect(
      second.saveSchedule(d, { server: 'town', channel_id: 4, events: [] }, 2, next.signal)
    ).rejects.toThrow()
    expect(await second.list()).toEqual([])
  } finally {
    delayed.resolve(page('Private'))
    first.close()
    second.close()
    await eraseDownloads(owner)
    await eraseDownloads(next)
  }
})
