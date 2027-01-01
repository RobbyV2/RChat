import { expect, test } from 'bun:test'
import { getEventListeners } from 'node:events'
import { renderToStaticMarkup } from 'react-dom/server'
import { DeviceQueue, deviceQueue } from '../letters/device_queue'
import { delivery } from '../letters/dispatch'
import { lettersService } from '../letters/remote'
import { ManualTime, flush } from '../clock'
import { Secret } from '../secret'
import { testAccount } from './test_account'
import { AccountProvider } from '../client/react'
import { ScheduledLetters } from '../../components/letters/scheduled_letters'
import { LetterComposer } from '../../components/letters/letter_composer'
import { ops, sendTo } from '../asks'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'

test('reconnecting between the last poll and expiry sends once and releases the poll', async () => {
  const page = new EventTarget()
  own(Object.getOwnPropertyDescriptor(globalThis, 'window'), previous => {
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  Object.defineProperty(globalThis, 'window', { configurable: true, value: page })
  const clock = new ManualTime()
  const session = new AbortController()
  let online = false
  const queue = new DeviceQueue(clock, session.signal, () => online)
  let attempts = 0
  queue.add(clock.now(), 'sealed', '', async () => attempts++)
  clock.advance(239_000)
  expect(queue.get()[0].status).toBe('offline')
  online = true
  page.dispatchEvent(new Event('online'))
  page.dispatchEvent(new Event('online'))
  expect(clock.pending).toBe(0)
  expect(getEventListeners(page, 'online')).toHaveLength(0)
  await flush()
  expect(queue.get()[0].status).toBe('sent')
  clock.advance(1_000)
  expect(attempts).toBe(1)

  online = false
  queue.add(clock.now(), 'sealed', '', async () => attempts++)
  clock.set(clock.now() + 240_000)
  online = true
  page.dispatchEvent(new Event('online'))
  expect(queue.get()[1].status).toBe('expired')
  expect(clock.pending).toBe(0)

  online = false
  queue.add(clock.now(), 'plain', '', async () => attempts++)
  expect(getEventListeners(page, 'online')).toHaveLength(1)
  session.abort()
  expect(getEventListeners(page, 'online')).toHaveLength(0)
  expect(getEventListeners(page, 'offline')).toHaveLength(0)
  expect(clock.pending).toBe(0)
  online = true
  page.dispatchEvent(new Event('online'))
  await flush()
  expect(attempts).toBe(1)
})

test('device delivery waits for connectivity, runs once and releases a signed-out account', async () => {
  const clock = new ManualTime()
  const session = new AbortController()
  let online = false
  const tasks = new DeviceQueue(clock, session.signal, () => online)
  let attempts = 0
  const send = async () => {
    attempts++
  }
  tasks.add(clock.now() + 1000, 'plain', 'Trip', send)
  clock.advance(999)
  expect(tasks.get()[0].status).toBe('waiting')
  clock.advance(1)
  expect(tasks.get()[0].status).toBe('offline')
  expect(attempts).toBe(0)
  online = true
  clock.advance(15000)
  await flush()
  expect(tasks.get()[0].status).toBe('sent')
  clock.advance(70000)
  expect(attempts).toBe(1)
  const id = tasks.add(clock.now() + 1000, 'forward', 'Forward', send)
  expect(tasks.remove(id)).toBe(true)
  tasks.add(clock.now() + 2000, 'sealed', 'sensitive title', send)
  expect(JSON.stringify(tasks.get())).not.toContain('sensitive title')
  session.abort()
  expect(tasks.get()).toEqual([])
  expect(clock.pending).toBe(0)
  clock.advance(30000)
  expect(attempts).toBe(1)
})

test('rescheduling replaces the old timer and never rewrites reviewed or dispatched mail', async () => {
  const clock = new ManualTime()
  const queue = new DeviceQueue(clock, new AbortController().signal, () => true)
  let attempts = 0
  const id = queue.add(clock.now() + 1000, 'forward', 'Travel', async () => attempts++)
  expect(queue.reschedule(id, clock.now() + 5000)).toBe(true)
  expect(clock.pending).toBe(1)
  clock.advance(1000)
  await flush()
  expect(attempts).toBe(0)
  clock.advance(4000)
  expect(queue.reschedule(id, clock.now() + 2000)).toBe(false)
  await flush()
  expect(attempts).toBe(1)
  const sealed = queue.add(clock.now() + 500, 'sealed', '', async () => attempts++)
  expect(queue.reschedule(sealed, clock.now() + 7000)).toBe(false)
  expect(queue.remove(sealed)).toBe(true)
  expect(clock.pending).toBe(0)
})

test('a stale sealed approval expires and a lost response never retries a non-idempotent send', async () => {
  const clock = new ManualTime()
  const queue = new DeviceQueue(clock, new AbortController().signal, () => false)
  let count = 0
  queue.add(clock.now() + 1, 'sealed', 'never shown', async () => count++)
  clock.advance(245000)
  expect(queue.get()[0].status).toBe('expired')
  expect(count).toBe(0)
  const live = new DeviceQueue(clock, new AbortController().signal)
  live.add(clock.now() + 1, 'plain', 'hello', async () => {
    count++
    throw Error('lost response')
  })
  clock.advance(1)
  await flush()
  expect(live.get()[0].status).toBe('failed')
  clock.advance(600000)
  expect(count).toBe(1)
})

test('a scheduled operation cannot cross actor changes and uses precisely the selected recipients', async () => {
  const owner = testAccount('alice')
  owner.store.setState({ token: Secret.of('token') })
  const service = lettersService(request => sendTo(owner, request))
  const draft = {
    to: ['bob'],
    cc: ['carol'],
    bcc: ['eve'],
    subject: 'Title',
    body: 'A private copy',
  }
  let sends = 0
  answerOp(owner.api, ops.letters_create, args => {
    sends++
    expect(args.body).toEqual(draft)
    return { cid: 'one', id: 'one', local: [], remote: [] }
  })
  const action = { owner, account: 'alice', service, carriers: [], sealed: false, forward: false }
  const send = delivery(action, draft)
  await send()
  owner.store.setState({ token: Secret.of('new token') })
  await expect(send()).rejects.toThrow('changed')
  expect(sends).toBe(1)
  expect(() => delivery(action, { ...draft, bcc: ['p2p:contact'] })).toThrow('identity')
  expect(() => delivery({ ...action, sealed: true }, { ...draft, sealed: true })).toThrow('sealed')
})

test('the main schedule shows and cancels device jobs while sealed drafts require review', () => {
  const account = testAccount('alice')
  const queue = deviceQueue(account)
  const id = queue.add(account.time.now() + 900000, 'sealed', 'do not show', async () => {})
  const props = {
    account: 'alice',
    home: account.conn.origin,
    storage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  }
  const page = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ScheduledLetters {...props} close={() => {}} list={async () => []} />
    </AccountProvider>
  )
  expect(page).toContain('Cancel scheduled send')
  expect(page).toContain('Keep this tab open')
  expect(page).not.toContain('do not show')
  expect(queue.remove(id)).toBe(true)
  const composer = renderToStaticMarkup(
    <AccountProvider session={account}>
      <LetterComposer
        {...props}
        draftId="sealed"
        initial={{ sealed: true }}
        onDeviceSchedule={() => {}}
        onSend={async () => {}}
      />
    </AccountProvider>
  )
  expect(composer).toContain('Review encryption')
  expect(composer).not.toContain('Send later')
})
