import { describe, expect, test } from 'bun:test'
import { deliverInboxHook, inboxHookOrigin } from '../api/public'
import { ManualTime } from '../clock'
import { LIMITS } from '../inbox/program'
import { createQueue, type Proposal, type QueueIO } from '../inbox/queue'
import {
  inboxActionOf,
  inboxActions,
  invokeInboxAction,
  registerInboxAction,
} from '../plugins/inbox'
import { Secret } from '../secret'
import { user } from './fixtures'
import { testAccount } from './test_account'

const offer = (key = 'a', over: Partial<Proposal> = {}): Proposal => ({
  key,
  adapter: 'instance',
  identity: 'lee',
  label: 'Lee',
  inThread: false,
  actor: user('kay'),
  where: { kind: 'dm' },
  kind: 'mention',
  conversation: 'd1',
  rule: '1',
  name: 'My rule',
  action: { kind: 'send', value: 'Received.' },
  plugin: null,
  protection: 'Encrypted',
  ...over,
})

function fixture(deliver?: QueueIO['deliver']) {
  const clock = new ManualTime()
  const sent: string[] = []
  const q = createQueue(clock, {
    origin: url => inboxHookOrigin(url, []),
    deliver:
      deliver ??
      (async job => {
        sent.push(job.key)
        return 'sent'
      }),
  })
  return { q, clock, sent }
}

describe('Review queue', () => {
  test('one review across duplicate rules, duplicate delivery and double clicks', async () => {
    const { q, sent } = fixture()
    q.offer(offer())
    q.offer(offer('a', { rule: '2' }))
    q.offer(offer('a', { action: { kind: 'send', value: 'RECEIVED.' } }))
    expect(q.get().pending).toHaveLength(1)
    expect(sent).toEqual([])
    const id = q.get().pending[0].id
    await Promise.all([q.approve(id, { repeat: false }), q.approve(id, { repeat: false })])
    q.offer(offer())
    expect(q.get().pending).toEqual([])
    expect(sent).toEqual(['a'])
    expect(q.get().recent[0].result).toBe('sent')
  })

  test('named tasks coalesce across events until done', async () => {
    const { q, sent } = fixture()
    const task = (key: string) => offer(key, { action: { kind: 'queue', value: 'Check release' } })
    q.offer(task('1'))
    q.offer(task('2'))
    expect(q.get().pending).toHaveLength(1)
    await q.approve(q.get().pending[0].id, { repeat: true })
    q.offer(task('3'))
    expect(q.get().pending[0].key).toBe('3')
    expect(q.get().grants).toEqual([])
    expect(sent).toEqual([])
  })

  test('once coalesces waiting automations without merging identities or senders', () => {
    const { q } = fixture()
    const action = { kind: 'send', value: 'On it.', once: true } as const
    q.offer(offer('first', { action }))
    q.offer(offer('duplicate', { action }))
    q.offer(offer('other-sender', { action, actor: user('bev') }))
    q.offer(offer('other-identity', { action, identity: 'another' }))
    q.offer(offer('other-conversation', { action, conversation: 'd9' }))
    expect(q.get().pending.map(j => j.key)).toEqual([
      'first',
      'other-sender',
      'other-identity',
      'other-conversation',
    ])
    q.dismiss(1)
    q.offer(offer('next', { action }))
    expect(q.get().pending.at(-1)?.key).toBe('next')
  })

  test('a grant never authorizes a different sender, identity, place, action or protection', async () => {
    const { q, clock, sent } = fixture()
    q.offer(offer())
    await q.approve(1, { repeat: true })
    clock.advance(60_001)
    const changes: Partial<Proposal>[] = [
      { actor: user('ren') },
      { conversation: 'd2' },
      { identity: 'another' },
      { adapter: 'p2p:b' },
      { action: { kind: 'send', value: 'Other' } },
      { protection: 'Plain' },
      { rule: '2' },
      { kind: 'reply' },
    ]
    for (const [n, fields] of changes.entries()) q.offer(offer(String(n), fields))
    expect(q.get().pending).toHaveLength(changes.length)
    q.offer(offer('next'))
    await clock.flush()
    expect(sent).toEqual(['a', 'next'])
    expect(q.get().grants[0].remaining).toBe(LIMITS.grantUses - 1)
    q.revoke(1)
    clock.advance(60_001)
    q.offer(offer('last'))
    expect(sent).toEqual(['a', 'next'])
  })

  test('a one-off review replaces an existing permission, including a different hook address', async () => {
    const { q, clock, sent } = fixture()
    const action = { kind: 'webhook', value: 'builds' } as const
    q.offer(offer('first', { action }))
    q.offer(offer('earlier', { action }))
    await q.approve(1, { repeat: true, url: Secret.of('https://one.example.com/a') })
    expect(q.get().grants[0].origin).toBe('https://one.example.com')
    clock.advance(60_001)
    await q.approve(2, { repeat: false, url: Secret.of('https://two.example.com/b') })
    expect(q.get().grants).toHaveLength(0)
    clock.advance(60_001)
    q.offer(offer('later', { action }))
    await clock.flush()
    expect(sent).toEqual(['first', 'earlier'])
    expect(q.get().pending.map(j => j.key)).toEqual(['later'])
  })

  test('a manual review waits for a fresh click without consuming a permission', async () => {
    const { q, clock, sent } = fixture()
    q.offer(offer('first'))
    q.offer(offer('second'))
    await q.approve(1, { repeat: true })
    const review = q.get().pending[0]
    expect(q.retryAt(review)).toBe(clock.elapsed() + 5000)
    await q.approve(review.id, { repeat: false })
    expect(q.get().grants).toHaveLength(1)
    clock.advance(5000)
    expect(q.retryAt(review)).toBeNull()
    expect(q.get().pending).toEqual([review])
    expect(sent).toEqual(['first'])
    await q.approve(review.id, { repeat: false })
    expect(q.get().grants).toHaveLength(0)
    expect(sent).toEqual(['first', 'second'])
  })

  test('the global limit also applies across places and leaves local tasks available', async () => {
    const { q, clock, sent } = fixture()
    for (let i = 0; i < LIMITS.minute; i++) {
      q.offer(offer(String(i), { conversation: 'd' + i }))
      await q.approve(i + 1, { repeat: false })
    }
    q.offer(offer('another', { conversation: 'different' }))
    q.offer(offer('local', { action: { kind: 'queue', value: 'Review' } }))
    const [post, local] = q.get().pending
    expect(q.retryAt(local)).toBeNull()
    expect(q.retryAt(post)).toBe(clock.elapsed() + 60_000)
    await q.approve(local.id, { repeat: false })
    await q.approve(post.id, { repeat: false })
    expect(q.get().pending).toEqual([post])
    expect(sent).toHaveLength(LIMITS.minute)
    clock.advance(60_000)
    expect(q.retryAt(post)).toBeNull()
  })

  test('a repeating grant expires and automatic replies cannot form a rapid loop', async () => {
    const { q, clock, sent } = fixture()
    q.offer(offer())
    await q.approve(1, { repeat: true })
    q.offer(offer('b'))
    expect(q.get().recent[0].result).toBe('limited')
    clock.advance(LIMITS.grantMs + 1)
    q.offer(offer('c'))
    expect(q.get().grants).toEqual([])
    expect(sent).toEqual(['a'])
    clock.advance(LIMITS.reviewMs)
    expect(q.get().pending).toEqual([])
    expect(q.get().recent[0].result).toBe('expired')
  })

  test('a review and a grant both end across sleep even when elapsed time paused', async () => {
    const { q, clock, sent } = fixture()
    q.offer(offer('first'))
    clock.set(clock.now() + LIMITS.reviewMs)
    await q.approve(1, { repeat: true })
    expect(sent).toEqual([])
    expect(q.get().recent[0].result).toBe('expired')
    q.offer(offer('second'))
    await q.approve(2, { repeat: true })
    clock.set(clock.now() + LIMITS.grantMs)
    q.offer(offer('third'))
    expect(q.get().grants).toEqual([])
    expect(q.get().pending[0].key).toBe('third')
    expect(sent).toEqual(['second'])
  })

  test('an older arrival waiting on a page cannot use a newer permission', async () => {
    const { q, clock, sent } = fixture()
    const earlier = q.stamp()
    q.offer(offer('first'))
    await q.approve(1, { repeat: true })
    clock.advance(60_001)
    q.offer(offer('earlier'), earlier)
    expect(q.get().pending.map(p => p.key)).toEqual(['earlier'])
    expect(sent).toEqual(['first'])
    q.offer(offer('later'))
    await clock.flush()
    expect(sent).toEqual(['first', 'later'])
  })

  test('the queue owns frozen copies of reviewed fields and the approval cannot change while pending', async () => {
    const { q } = fixture()
    const offered = offer('first')
    q.offer(offered)
    offered.action.value = 'changed'
    offered.actor.username = 'other'
    const job = q.get().pending[0]
    expect(job.action.value).toBe('Received.')
    expect(job.actor.username).toBe('kay')
    for (const obj of [job, job.actor, job.action, job.where, q.get(), q.get().pending])
      expect(Object.isFrozen(obj)).toBe(true)
    const approval = { repeat: false }
    const pending = q.approve(1, approval)
    approval.repeat = true
    await pending
    expect(q.get().grants).toEqual([])
  })

  test('a clock jump between resolving and sending invalidates an in-flight approval', async () => {
    let sent = false
    const { q, clock } = fixture(async (_job, _url, _signal, current) => {
      await Promise.resolve()
      if (current()) sent = true
      return sent ? 'sent' : 'skipped'
    })
    q.offer(offer())
    const pending = q.approve(1, { repeat: true })
    clock.set(clock.now() + 60_000)
    await pending
    expect(sent).toBe(false)
    expect(q.get().grants).toEqual([])
  })

  test('bounded queue and history, no silent overflow', () => {
    const { q, clock } = fixture()
    for (let n = 0; n < LIMITS.pending + 3; n++) q.offer(offer(String(n)))
    expect(q.get().pending).toHaveLength(LIMITS.pending)
    expect(q.get().missed).toBe(3)
    clock.advance(LIMITS.reviewMs)
    expect(q.get().recent).toHaveLength(LIMITS.recent)
    expect(q.get().pending).toHaveLength(0)
  })

  test('reset and timeout abort a stuck delivery without recording a late grant', async () => {
    const signals: AbortSignal[] = []
    const { q, clock } = fixture(async (_job, _url, signal) => {
      signals.push(signal)
      return new Promise(() => {})
    })
    q.offer(offer())
    const pending = q.approve(1, { repeat: true })
    q.reset()
    await pending
    expect(signals[0].aborted).toBe(true)
    expect(q.get().recent).toEqual([])
    clock.advance(70_000)
    q.offer(offer('b'))
    const next = q.approve(2, { repeat: true })
    clock.advance(20_000)
    await next
    expect(signals[1].aborted).toBe(true)
    expect(q.get().grants).toEqual([])
    expect(q.get().running).toBeNull()
  })
})

describe('Inbox connectors', () => {
  test('only external HTTPS sites with a public suffix and path', () => {
    for (const address of [
      'http://example.com/h',
      'https://localhost/h',
      'https://internal.local/h',
      'https://127.0.0.1/h',
      'https://[::1]/h',
      'https://0x7f000001/h',
      'https://user@example.com/h',
      'https://example.com/h?token=x',
      'https://example.com/h#x',
      'https://example.com:8443/h',
      'https://example.com/',
      'https://home.example.com/h',
    ])
      expect(inboxHookOrigin(Secret.of(address), ['https://home.example.com'])).toBeNull()
  })

  test('only the fixed event leaves, and the secret path stays outside all snapshots', async () => {
    const secret = Secret.of('https://events.example.com/hidden')
    const calls: RequestInit[] = []
    const { q } = fixture(async (_job, url, signal) => {
      if (!url) return 'failed'
      return (await deliverInboxHook(url, [], signal, async (_input, init = {}) => {
        calls.push(init)
        return new Response(null, { status: 204 })
      }))
        ? 'sent'
        : 'failed'
    })
    q.offer(offer('a', { action: { kind: 'webhook', value: 'builds' } }))
    await q.approve(1, { repeat: true, url: secret })
    expect(calls[0]).toMatchObject({
      method: 'POST',
      credentials: 'omit',
      redirect: 'error',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
      body: '{"event":"inbox.match"}',
      headers: { 'Content-Type': 'application/json' },
    })
    expect(q.get().grants[0].origin).toBe('https://events.example.com')
    expect(JSON.stringify(q.get())).not.toContain('hidden')
  })

  test('plugin consent is bound to the account, installation and session', async () => {
    const account = testAccount('lee')
    const other = testAccount('kay')
    const events: string[] = []
    let allowed = true
    const endpoint = {
      plugin: 'calendar',
      action: 'remind',
      label: 'Create reminder',
      allowed: () => allowed,
      notify: async (event: string) => {
        events.push(event)
      },
    }
    const options = inboxActions(account)
    const counts: number[] = []
    const unsubscribe = options.subscribe(() => counts.push(options.get().length))
    expect(options.get()).toEqual([])
    const stop = registerInboxAction(account, endpoint)
    const receipt = inboxActionOf(account, 'calendar.remind')!
    expect(options.get()).toEqual([{ id: 'calendar.remind', label: 'Create reminder' }])
    expect(options.get()).toBe(options.get())
    expect(inboxActions(other).get()).toEqual([])
    const signal = new AbortController().signal
    expect(await invokeInboxAction(other, receipt, signal)).toBe(false)
    expect(await invokeInboxAction(account, receipt, signal)).toBe(true)
    allowed = false
    expect(await invokeInboxAction(account, receipt, signal)).toBe(false)
    stop()
    allowed = true
    registerInboxAction(account, endpoint)
    expect(await invokeInboxAction(account, receipt, signal)).toBe(false)
    account.lifetime.endSession()
    expect(inboxActionOf(account, 'calendar.remind')).toBeNull()
    expect(events).toEqual(['inbox.match'])
    unsubscribe()
    expect(counts).toEqual([1, 0, 1, 0])
  })
})
