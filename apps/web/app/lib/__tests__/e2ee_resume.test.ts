import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { resumeAfter } from '../platform/background'
import { RESUME_GAP_MS, resumed } from '../e2ee/resume'

const page = () => {
  const on = new Map<string, Set<() => void>>()
  const doc = {
    visibilityState: 'visible',
    addEventListener: (type: string, fn: () => void) => {
      if (!on.has(type)) on.set(type, new Set())
      on.get(type)!.add(fn)
    },
    removeEventListener: (type: string, fn: () => void) => void on.get(type)?.delete(fn),
  }
  const fire = (type: string) => on.get(type)?.forEach(fn => fn())
  const visible = (shown: boolean) => {
    doc.visibilityState = shown ? 'visible' : 'hidden'
    fire('visibilitychange')
  }
  return { doc, fire, visible, count: () => [...on.values()].reduce((n, s) => n + s.size, 0) }
}

test('a page away past the gap resumes once with how long it was away', () => {
  const time = new ManualTime()
  const p = page()
  const away: number[] = []
  const off = resumeAfter(
    RESUME_GAP_MS,
    ms => away.push(ms),
    () => time.now(),
    p.doc
  )
  p.visible(false)
  time.set(time.now() + 30_000)
  p.visible(true)
  expect(away).toEqual([])
  p.visible(false)
  time.set(time.now() + 600_000)
  p.visible(true)
  p.visible(true)
  expect(away).toEqual([600_000])
  // A frozen page that never hid (the system froze it in place).
  p.fire('freeze')
  time.set(time.now() + 120_000)
  p.fire('resume')
  expect(away).toEqual([600_000, 120_000])
  off()
  expect(p.count()).toBe(0)
})

test('a page that starts hidden counts from its start', () => {
  const time = new ManualTime()
  const p = page()
  p.doc.visibilityState = 'hidden'
  const away: number[] = []
  resumeAfter(
    RESUME_GAP_MS,
    ms => away.push(ms),
    () => time.now(),
    p.doc
  )
  time.set(time.now() + RESUME_GAP_MS)
  p.visible(true)
  expect(away).toEqual([RESUME_GAP_MS])
})

test('a resume after a 10-minute suspend connects again once and refreshes the call', async () => {
  const time = new ManualTime()
  const p = page()
  const done: string[] = []
  let owned = true
  let connected = true
  let call: { resume(): Promise<void> } | null = null
  resumeAfter(
    RESUME_GAP_MS,
    () =>
      resumed({
        owned: () => owned,
        connected: () => connected,
        reconnect: () => void done.push('reconnect'),
        call: () => call,
      }),
    () => time.now(),
    p.doc
  )
  const sleep = (ms: number) => {
    p.visible(false)
    time.set(time.now() + ms)
    p.visible(true)
  }
  sleep(600_000)
  expect(done).toEqual(['reconnect'])
  call = { resume: async () => void done.push('call') }
  sleep(600_000)
  expect(done).toEqual(['reconnect', 'reconnect', 'call'])
  // A connection already down reconnects by itself, and catches up once it is back.
  connected = false
  sleep(600_000)
  expect(done).toEqual(['reconnect', 'reconnect', 'call', 'call'])
  // Another tab runs the device's encryption.
  owned = false
  sleep(600_000)
  expect(done.length).toBe(4)
})
