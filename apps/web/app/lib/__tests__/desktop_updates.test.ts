import { describe, expect, test } from 'bun:test'
import {
  downloadProgress,
  latestUpdate,
  releaseNotes,
  titleBarUpdate,
  updateChoice,
  updateStatus,
  type UpdateStatus,
} from '../desktop_updates'
import { shellOf, watchUpdates, type Invoke } from '../platform/desktop'
import { createUpdateFeed } from '../platform/update_feed'

const base = { token: 3, revision: 5, checkedAt: 42, channel: 'stable' } as const
const offer = { version: '1.2.3', tag: '1.2.3' }
const found = { ...base, phase: 'available', offer, error: null } as const
const download = { ...base, phase: 'downloading', offer, received: 5, total: 8 } as const
const ready = { ...found, phase: 'ready', revision: 6 } as const

describe('desktop update actions', () => {
  test('offers require a download, verified files offer restart, errors retry by phase', () => {
    expect(updateChoice(found).action).toBe('download')
    expect(updateChoice(download).action).toBe('cancel')
    expect(updateChoice({ ...base, offer, phase: 'verifying' }).action).toBeUndefined()
    expect(updateChoice(ready).action).toBe('install')
    expect(updateChoice({ ...found, error: 'Interrupted' }).label).toBe('Retry download')
    expect(updateChoice({ ...ready, error: 'Failed' }).action).toBe('install')
    expect(updateChoice({ ...base, phase: 'idle', error: 'Failed' }).action).toBe('check')
    expect(
      updateChoice({ ...base, phase: 'unavailable', reason: 'Managed' }).action
    ).toBeUndefined()
    expect(latestUpdate(ready, found)).toBe(ready)
  })

  test('progress never rounds up to complete or invents a total', () => {
    expect(downloadProgress(download)).toEqual({ text: '5 B of 8 B (62%)', percent: 62 })
    expect(downloadProgress({ ...download, total: null })).toEqual({
      text: '5 B downloaded',
      percent: null,
    })
    for (const bad of [{ received: -1 }, { total: 0 }, { received: 9 }, { total: 2 ** 30 }])
      expect(updateStatus.parse({ ...download, ...bad }).ok).toBe(false)
    expect(updateStatus.parse({ ...ready, offer: { ...offer, tag: '../other' } }).ok).toBe(false)
    expect(releaseNotes(offer)).toBe('https://github.com/RobbyV2/RChat/releases/tag/1.2.3')
  })

  test('only an action and the native token go back over IPC', async () => {
    const calls: unknown[] = []
    const invoke: Invoke = async <T>(cmd: string, args?: unknown) => {
      calls.push([cmd, args])
      return ready as T
    }
    expect(await shellOf(invoke).update(3, 'install')).toEqual(ready)
    expect(calls).toEqual([['update_action', { token: 3, action: 'install' }]])
  })

  test('subscribes before reading and ignores old and post-unmount results', async () => {
    const seen: UpdateStatus[] = []
    let push: (payload?: unknown) => void = () => {}
    let removed = false
    const hydrated = Promise.withResolvers<UpdateStatus>()
    const stop = watchUpdates(
      s => seen.push(s),
      () => {
        throw new Error('unexpected error')
      },
      async (_, receive) => {
        push = receive
        return () => {
          removed = true
        }
      },
      () => hydrated.promise
    )
    push(ready)
    push({ ...found, revision: 7, phase: 'unexpected' })
    hydrated.resolve(found)
    await hydrated.promise
    await Promise.resolve()
    expect(seen).toEqual([ready])
    stop()
    push({ ...found, revision: 8 })
    await Promise.resolve()
    expect(removed).toBe(true)
    expect(seen).toEqual([ready])
  })
})

describe('the shared desktop update view', () => {
  test('one listener serves the title bar, dialog and settings', () => {
    let opened = 0
    let stopped = 0
    const feed = createUpdateFeed(
      {
        update: async () => ready,
        updateStatus: async () => found,
      },
      receive => {
        opened++
        receive(found)
        return () => {
          stopped++
        }
      }
    )
    const a = feed.subscribe(() => {})
    const b = feed.subscribe(() => {})
    feed.show()
    expect(feed.read().open).toBe(true)
    expect(feed.read().state).toEqual(found)
    feed.close()
    expect(feed.read().state).toEqual(found)
    expect(opened).toBe(1)
    a()
    expect(stopped).toBe(0)
    b()
    expect(stopped).toBe(1)
  })

  test('an earlier request cannot hide cancellation or overwrite its result', async () => {
    const bytes = Promise.withResolvers<UpdateStatus>()
    const cancelled = { ...found, token: 5, revision: 7 }
    const calls: unknown[] = []
    let send: (state: UpdateStatus) => void = () => {}
    const feed = createUpdateFeed(
      {
        updateStatus: async () => found,
        update: async (token, action) => {
          calls.push([token, action])
          return action === 'download' ? bytes.promise : cancelled
        },
      },
      receive => {
        send = receive
        return () => {}
      }
    )
    const stop = feed.subscribe(() => {})
    send(found)
    const pending = feed.run(3, 'download')
    await feed.run(3, 'download')
    send({ ...download, token: 4, revision: 6 })
    await feed.run(4, 'cancel')
    bytes.reject(new Error('cancelled'))
    await pending
    expect(calls).toEqual([
      [3, 'download'],
      [4, 'cancel'],
    ])
    expect(feed.read()).toMatchObject({ state: cancelled, pending: null, problem: null })
    stop()
  })

  test('the button reflects status and cannot trigger an installation', () => {
    expect(titleBarUpdate(found)).toBe('download')
    expect(titleBarUpdate(download)).toBe('progress')
    expect(titleBarUpdate(ready)).toBe('restart')
    expect(titleBarUpdate({ ...ready, error: 'Try again' })).toBe('retry')
    expect(titleBarUpdate({ ...base, phase: 'current' })).toBeNull()
  })
})

test('retry after a listener failure restores progress and cancellation', () => {
  let opened = 0
  let closed = 0
  let push: (next: UpdateStatus) => void = () => {}
  const feed = createUpdateFeed(
    {
      updateStatus: async () => found,
      update: async () => ready,
    },
    (receive, failed) => {
      opened++
      if (opened === 1) failed('Could not listen')
      else {
        push = receive
        receive(found)
      }
      return () => {
        closed++
      }
    }
  )
  const stop = feed.subscribe(() => {})
  expect(feed.read()).toMatchObject({ state: null, problem: 'Could not listen' })
  feed.retry()
  feed.retry()
  expect(opened).toBe(2)
  expect(closed).toBe(1)
  push({ ...download, token: 4, revision: 6 })
  expect(feed.read().problem).toBeNull()
  expect(updateChoice(feed.read().state!).action).toBe('cancel')
  stop()
  expect(closed).toBe(2)
})
