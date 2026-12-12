import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Loaded } from '../../components/loaded'
import { ApiError } from '../api'
import { ManualTime } from '../clock'
import {
  DEFAULT_VIEW,
  entryOf,
  type InboxAdapter,
  type InboxEntry,
  type SourcePage,
} from '../inbox'
import { inboxLoads } from '../inbox_list'
import type { InboxItem } from '../types'
import { user } from './fixtures'

const entry = (adapter: string, id: number, at: number, unread = true): InboxEntry =>
  entryOf(adapter, {
    source: 'ping',
    id,
    kind: 'mention',
    unread,
    created_at: at,
    actor: user('bob'),
    emoji: null,
    role: null,
    scope: 'c1',
    server: 's',
    server_name: 'Server',
    channel_name: 'general',
    message_id: id,
    thread_root_id: null,
    content: `note ${id}`,
    media_filename: null,
  } as InboxItem)

const settle = async () => {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

const source = (id: string, answer: (cursor: string | null) => Promise<SourcePage>) => {
  const marked: string[] = []
  const adapter: InboxAdapter = {
    id,
    load: (_view, cursor) => answer(cursor),
    markRead: e => {
      marked.push(e.key)
      return Promise.resolve()
    },
    markAll: (_view, shown) => {
      marked.push(`all:${shown.length}`)
      return Promise.resolve()
    },
    open: () => {},
  }
  return { adapter, marked }
}

const draw = (loads: ReturnType<typeof inboxLoads>) =>
  renderToStaticMarkup(
    <Loaded load={loads.list.get()} what="notifications" empty="caught up">
      {found => (
        <b>
          {found.entries.map(e => e.content).join('|')}
          {found.failure !== null && ' (failed)'}
          {found.more && ' (more)'}
        </b>
      )}
    </Loaded>
  )

const inbox = (...adapters: InboxAdapter[]) =>
  inboxLoads(new ManualTime(0), adapters, DEFAULT_VIEW, () => true)

const down = () => Promise.reject(new ApiError('Busy', 503))

describe('the inbox list', () => {
  test('a channel deadline hides the excerpt and retires the row before opening the next page', async () => {
    const clock = new ManualTime(0)
    const timed = entryOf('a', {
      ...(entry('a', 1, 10).raw as InboxItem),
      expires_at: 3,
      media_filename: 'private.txt',
    })
    expect(timed.content).toBeNull()
    expect(timed.media).toBeNull()
    expect(timed.expiresAtMs).toBe(3000)
    const kept = entry('a', 2, 5)
    const a = source('a', async cursor =>
      cursor ? { entries: [kept], next: null } : { entries: [timed], next: 'older' }
    )
    const loads = inboxLoads(clock, [a.adapter], DEFAULT_VIEW, () => true)
    const stop = loads.start()
    await settle()
    clock.advance(2999)
    expect(loads.entries.get()).toEqual([timed])
    clock.advance(1)
    await settle()
    expect(loads.entries.get()).toEqual([kept])
    loads.read(timed)
    expect(a.marked).toEqual([])
    stop()
    expect(clock.pending).toBe(0)
  })

  test('is loading until its sources answer, then shows their entries by time', async () => {
    const a = source('a', () => Promise.resolve({ entries: [entry('a', 1, 10)], next: null }))
    const b = source('b', () => Promise.resolve({ entries: [entry('b', 2, 20)], next: null }))
    const loads = inbox(a.adapter, b.adapter)
    expect(loads.list.get().status).toBe('loading')
    loads.start()
    expect(loads.list.get().status).toBe('loading')
    await settle()
    expect(draw(loads)).toBe('<b>note 2|note 1</b>')
    expect(loads.anyUnread.get()).toBe(true)
  })

  test('with nothing to show it is empty, and without a source too', async () => {
    const loads = inbox(source('a', () => Promise.resolve({ entries: [], next: null })).adapter)
    loads.start()
    await settle()
    expect(draw(loads)).toContain('caught up')
    expect(inbox().list.get().status).toBe('empty')
  })

  test('a source that fails with nothing to show is a refusal that can be asked again', async () => {
    let up = false
    const a = source('a', () =>
      up ? Promise.resolve({ entries: [entry('a', 1, 10)], next: null }) : down()
    )
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    expect(draw(loads)).toContain('Could not load notifications.')
    up = true
    loads.list.get().retry?.()
    await settle()
    expect(draw(loads)).toBe('<b>note 1</b>')
  })

  test('available notifications stay visible when a different source fails', async () => {
    const a = source('a', () => Promise.resolve({ entries: [entry('a', 1, 10)], next: null }))
    const loads = inbox(a.adapter, source('b', down).adapter)
    loads.start()
    await settle()
    expect(draw(loads)).toBe('<b>note 1 (failed) (more)</b>')
  })

  test('pages through an available source and retries only the failed cursor', async () => {
    const requests: (string | null)[] = []
    const a = source('a', async cursor => {
      requests.push(cursor)
      if (!cursor) return { entries: [entry('a', 1, 30)], next: 'older' }
      if (requests.length === 2) return down()
      return { entries: [entry('a', 2, 10)], next: null }
    })
    let others = 0
    const b = source('b', async cursor => {
      others++
      return cursor
        ? { entries: [entry('b', 4, 5)], next: null }
        : { entries: [entry('b', 3, 20)], next: 'older' }
    })
    const loads = inbox(a.adapter, b.adapter)
    loads.start()
    await settle()
    loads.loadMore()
    await settle()
    expect(
      renderToStaticMarkup(
        <Loaded load={loads.list.get()} what="notifications" empty="empty">
          {found => (found.canPage ? 'can page' : 'done')}
        </Loaded>
      )
    ).toBe('can page')
    loads.loadMore()
    await settle()
    expect(draw(loads)).toBe('<b>note 1|note 3|note 4 (failed) (more)</b>')
    loads.retry()
    await settle()
    expect(draw(loads)).toBe('<b>note 1|note 3|note 2|note 4</b>')
    expect(requests).toEqual([null, 'older', 'older'])
    expect(others).toBe(2)
  })

  test('a later page that fails leaves the entries, with the failure beside them', async () => {
    const a = source('a', cursor =>
      cursor === null ? Promise.resolve({ entries: [entry('a', 1, 10)], next: 'p2' }) : down()
    )
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    expect(draw(loads)).toBe('<b>note 1 (more)</b>')
    loads.loadMore()
    await settle()
    expect(loads.list.get().status).toBe('ready')
    expect(draw(loads)).toBe('<b>note 1 (failed) (more)</b>')
  })

  test('pages that leave nothing to show are followed by the next ones', async () => {
    const asked: (string | null)[] = []
    const a = source('a', cursor => {
      asked.push(cursor)
      return Promise.resolve(
        cursor === null ? { entries: [], next: 'p2' } : { entries: [entry('a', 3, 30)], next: null }
      )
    })
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    expect(asked).toEqual([null, 'p2'])
    expect(draw(loads)).toBe('<b>note 3</b>')
  })

  test('reading an entry takes it off the unread list and marks it at its source', async () => {
    const one = entry('a', 1, 10)
    const a = source('a', () => Promise.resolve({ entries: [one, entry('a', 2, 5)], next: null }))
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    loads.read(one)
    expect(draw(loads)).toBe('<b>note 2</b>')
    expect(a.marked).toEqual([one.key])
    expect(loads.markedUntil()).toBeGreaterThan(0)
  })

  test('a filtered bulk mark uses only exact displayed entries and never a source bound', async () => {
    const rows = [entry('a', 3, 40), entry('a', 2, 30), entry('a', 1, 10)]
    const a = source('a', async () => ({ entries: rows, next: null }))
    const b = source('b', async () => ({ entries: [entry('b', 1, 20)], next: null }))
    const loads = inbox(a.adapter, b.adapter)
    loads.start()
    await settle()
    loads.readShown([rows[0], rows[2], entry('b', 1, 20)])
    expect(loads.marking.get()).toBe(true)
    expect(loads.entries.get().map(e => e.id)).toEqual([2, 1])
    await settle()
    expect(a.marked).toEqual([rows[0].key, rows[2].key])
    expect(b.marked).toEqual([])
    expect(loads.marking.get()).toBe(false)
  })

  test('refreshes one source without asking the other or cancelling its page', async () => {
    const clock = new ManualTime()
    const requests: string[] = []
    let send!: (page: SourcePage) => void
    const hosted = source('hosted', () => {
      requests.push('hosted')
      return new Promise(resolve => {
        send = resolve
      })
    })
    const peer = source('peer', async () => {
      requests.push('peer')
      return { entries: [entry('peer', requests.length, 20)], next: null }
    })
    const loads = inboxLoads(clock, [hosted.adapter, peer.adapter], DEFAULT_VIEW, () => true)
    const stop = loads.start()
    await settle()
    loads.refresh('peer')
    loads.refresh('peer')
    clock.advance(1000)
    send({ entries: [entry('hosted', 1, 10)], next: null })
    await settle()
    expect(requests).toEqual(['hosted', 'peer', 'peer'])
    expect(draw(loads)).toBe('<b>note 3|note 1</b>')
    loads.refresh('peer')
    stop()
    clock.advance(1000)
    expect(requests).toHaveLength(3)
  })

  test('access changes remove stale rows immediately and can restore them without a fetch', async () => {
    const one = entry('a', 1, 10)
    let visible = true
    let requests = 0
    let change!: (mode?: 'project' | 'refresh' | 'invalidate') => void
    let stopped = false
    const a = source('a', async () => {
      requests++
      return { entries: [one], next: null }
    })
    a.adapter.canList = () => visible
    a.adapter.subscribeRows = notify => {
      change = notify
      return () => {
        stopped = true
      }
    }
    const loads = inbox(a.adapter)
    const stop = loads.start()
    await settle()
    expect(loads.entries.get()).toEqual([one])
    visible = false
    change('project')
    expect(loads.entries.get()).toEqual([])
    loads.read(one)
    expect(a.marked).toEqual([])
    visible = true
    change('project')
    expect(loads.entries.get()).toEqual([one])
    expect(requests).toBe(1)
    stop()
    expect(stopped).toBe(true)
  })

  test('an edit invalidates an older cached page and cannot resurrect its previous body', async () => {
    const clock = new ManualTime()
    let changed!: Parameters<NonNullable<InboxAdapter['subscribeRows']>>[0]
    const newest = entry('a', 9, 90)
    const old = entry('a', 1, 10)
    const a = source('a', async cursor =>
      cursor ? { entries: [old], next: null } : { entries: [newest], next: 'older' }
    )
    a.adapter.subscribeRows = listener => {
      changed = listener
      return () => {}
    }
    const loads = inboxLoads(clock, [a.adapter], DEFAULT_VIEW, () => true)
    const stop = loads.start()
    await settle()
    loads.loadMore()
    await settle()
    changed('invalidate', row => row.id === 4)
    expect(loads.entries.get()).toEqual([newest, old])
    changed('invalidate', row => row.id === old.id)
    expect(loads.entries.get()).toEqual([])
    loads.read(old)
    expect(a.marked).toEqual([])
    clock.advance(500)
    await settle()
    expect(loads.entries.get()).toEqual([newest])
    stop()
  })

  test('a slow load gets only one follow-up even when arrivals continue', async () => {
    const clock = new ManualTime()
    let requests = 0
    let finish!: (p: SourcePage) => void
    const a = source('a', () => {
      requests++
      return new Promise(resolve => {
        finish = resolve
      })
    })
    const loads = inboxLoads(clock, [a.adapter], DEFAULT_VIEW, () => true)
    const stop = loads.start()
    for (let i = 0; i < 4; i++) {
      loads.refresh('a')
      clock.advance(1000)
    }
    expect(requests).toBe(1)
    finish({ entries: [], next: null })
    await settle()
    clock.advance(1000)
    expect(requests).toBe(2)
    stop()
    finish({ entries: [], next: null })
    await settle()
    clock.advance(1000)
    expect(requests).toBe(2)
  })

  test('a timed preview expires while the inbox stays open, without polling', async () => {
    const clock = new ManualTime()
    const timed = { ...entry('a', 1, 10), expiresAtMs: clock.now() + 3000 }
    const a = source('a', async () => ({ entries: [timed], next: null }))
    const loads = inboxLoads(clock, [a.adapter], DEFAULT_VIEW, () => true)
    const stop = loads.start()
    await settle()
    clock.advance(2999)
    expect(loads.entries.get()).toEqual([timed])
    clock.advance(1)
    expect(loads.entries.get()).toEqual([])
    loads.read(timed)
    expect(a.marked).toEqual([])
    stop()
    expect(clock.pending).toBe(0)
  })

  test('suppresses repeated cursors and bounds automatic empty pages', async () => {
    let calls = 0
    const a = source('a', async () => ({ entries: [], next: String(++calls) }))
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    expect(calls).toBe(4)
    expect(loads.list.get().status).toBe('ready')
    a.adapter.load = async (_view, cursor) => ({ entries: [], next: cursor })
    loads.loadMore()
    await settle()
    expect(loads.list.get().status).toBe('empty')
  })

  test('a gated entry cannot be marked directly or by a bulk action', async () => {
    const rows = [entry('a', 1, 10), entry('a', 2, 5)]
    const a = source('a', async () => ({ entries: rows, next: null }))
    a.adapter.canPreview = e => e.id === 2
    const loads = inbox(a.adapter)
    loads.start()
    await settle()
    loads.read(rows[0])
    loads.readAll()
    await settle()
    expect(a.marked).toEqual([rows[1].key])
    a.adapter.markRead = down
    loads.readShown(rows)
    await settle()
    expect(loads.markFailed.get()).toBe(true)
    expect(loads.anyUnread.get()).toBe(true)
  })

  test('what arrives after it stopped is dropped', async () => {
    const a = source('a', () => Promise.resolve({ entries: [entry('a', 1, 10)], next: null }))
    const loads = inbox(a.adapter)
    const stop = loads.start()
    stop()
    await settle()
    expect(loads.list.get().status).toBe('loading')
  })
})
