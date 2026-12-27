import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { DownloadedRoomEvents, savedCount } from '../../components/room/downloaded_room_events'
import { ops, type RoomEvent } from '../api/gen'
import { AccountProvider } from '../client/react'
import { Downloader } from '../offline/downloader'
import { channelAllowed } from '../offline/owner'
import { downloadSchedule } from '../offline/room_events'
import { eraseDownloads, openDownloads } from '../platform/web_downloads'
import { ChannelPermBit } from '../types'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { waitUntil } from './helpers/test_clock'
import { testAccount } from './test_account'

function fixture() {
  const account = testAccount('sam')
  const room = { ...textChannel(4), kind: 'voice' as const, my_perms: ChannelPermBit.ViewChannels }
  account.store.setState(s => ({
    me: me('sam', { servers: [summary('club')] }),
    servers: { club: serverDetail('club', { channels: [room] }) },
    guest: false,
    settings: { ...s.settings, room_events: true },
  }))
  const owner = {
    origin: account.conn.origin,
    instance: 'room-events',
    username: 'sam',
    device: 'personal',
    shared: false as const,
    signal: account.lifetime.sessionMark(),
  }
  const event: RoomEvent = {
    channel_id: 4,
    id: 7,
    server: 'club',
    title: 'Meet the team',
    description: 'Questions welcome',
    starts_at: 2_000_000_000,
    ends_at: null,
    status: 'live',
    started_at: 2_000_000_000,
    created_at: 1000,
    created_by: 'alice',
    can_manage: true,
    mine: true,
    interested: 6,
  }
  return { account, owner, event }
}

test('manual room schedules survive a restart, respect access and stay read-only', async () => {
  const { account, owner, event } = fixture()
  const downloader = new Downloader(
    account,
    owner,
    () => true,
    () => {}
  )
  downloader.available = () => true
  const scope = 'c:4'
  const target = downloader.target(scope, 'club')
  expect(target).not.toBeNull()
  expect(channelAllowed(account, 'club', 4)).toBe(false)
  expect(downloader.server('club')).toEqual([target!])
  answerOp(account.api, ops.channel_events, req => {
    expect(req.path.id).toBe(4)
    return { events: [event], manageable: [4], next: null }
  })
  try {
    await downloader.enqueue([target!], 0)
    await waitUntil(() => !downloader.state(scope), 'saving the schedule', 2000)
    downloader.close()
    const store = await openDownloads(owner)
    const other = { ...owner, username: 'alice' }
    const alt = await openDownloads(other)
    try {
      const download = (await store.get(scope))!
      const saved = download.saved!
      expect(savedCount(saved)).toBe('Room · 1 event')
      expect(saved.bytes).toBeGreaterThan(0)
      expect(saved.schedule?.events[0]).not.toHaveProperty('mine')
      expect(saved.schedule?.events[0]).not.toHaveProperty('can_manage')
      expect(saved.schedule?.events[0]).not.toHaveProperty('created_by')
      expect(await alt.list()).toEqual([])
      const html = renderToStaticMarkup(
        <AccountProvider session={account}>
          <DownloadedRoomEvents copy={saved} />
        </AccountProvider>
      )
      expect(html).toContain('Meet the team')
      expect(html).toContain('Questions welcome')
      expect(html).toContain('Live when saved')
      expect(html).not.toContain('Live now')
      expect(html).not.toContain('Notify me')
      const refreshing = await store.start(target!, 5, 0, download)
      const schedule = saved.schedule!
      await expect(
        store.saveSchedule(refreshing, { ...schedule, channel_id: 5 }, 6, owner.signal)
      ).rejects.toThrow()
      expect((await store.get(scope))!.saved).toEqual(saved)
      const refreshed = await store.saveSchedule(
        refreshing,
        { ...schedule, events: [] },
        7,
        owner.signal
      )
      expect(refreshed.saved!.schedule?.events).toEqual([])
      await store.remove(refreshed)
      expect(await store.list()).toEqual([])
    } finally {
      store.close()
      alt.close()
      await eraseDownloads(other)
    }
    account.store.setState({ staffOpen: [4] })
    expect(downloader.target(scope, 'club')).toBeNull()
    account.store.setState(s => ({
      staffOpen: [],
      settings: { ...s.settings, room_events: false },
    }))
    expect(downloader.target(scope, 'club')).toBeNull()
  } finally {
    downloader.close()
    await eraseDownloads(owner)
  }
})

test('downloads page through the selected room only and reject a repeated cursor', async () => {
  const { account, owner, event } = fixture()
  let next = 0
  const read = () =>
    downloadSchedule(account, 'club', 4, owner.signal, async () => {
      next++
    })
  answerOp(account.api, ops.channel_events, req =>
    req.query?.cursor === 'page2'
      ? { events: [{ ...event, id: 8, status: 'scheduled' }], manageable: [], next: null }
      : { events: [event], manageable: [], next: 'page2' }
  )
  expect((await read()).events.map(e => e.id)).toEqual([7, 8])
  expect(next).toBe(1)
  answerOp(account.api, ops.channel_events, req =>
    req.query?.cursor
      ? {
          events: [{ ...event, title: 'New time', starts_at: 2_000_000_500 }],
          manageable: [],
          next: null,
        }
      : { events: [event], manageable: [4], next: 'page2' }
  )
  const refreshed = await read()
  expect(refreshed.events).toHaveLength(1)
  expect(refreshed.events[0].title).toBe('New time')
  expect(refreshed.events[0]).not.toHaveProperty('can_manage')
  answerOp(account.api, ops.channel_events, () => ({
    events: [event],
    manageable: [],
    next: 'loop',
  }))
  await expect(read()).rejects.toThrow('Unexpected room schedule')
  answerOp(account.api, ops.channel_events, () => ({
    events: [{ ...event, channel_id: 8 }],
    manageable: [],
    next: null,
  }))
  await expect(read()).rejects.toThrow('Unexpected room schedule')
  account.lifetime.endSession()
  await expect(read()).rejects.toThrow()
})
