import { describe, expect, test } from 'bun:test'
import { deliverInboxHook, inboxHookOrigin } from '../api/public'
import { ManualTime } from '../clock'
import { LIMITS } from '../inbox/program'
import { createQueue, type Proposal, type QueueIO } from '../inbox/queue'
import { inboxActionOf, invokeInboxAction, registerInboxAction } from '../plugins/inbox'
import { Secret } from '../secret'
import { user } from './fixtures'
import { testAccount } from './test_account'

const offer = (key = 'a', over: Partial<Proposal> = {}): Proposal => ({
  key, adapter: 'instance', identity: 'lee', label: 'Lee', inThread: false, actor: user('kay'), where: { kind: 'dm' },
  kind: 'mention', conversation: 'd1', rule: '1', name: 'My rule',
  action: { kind: 'send', value: 'Received.' }, plugin: null, protection: 'Encrypted', ...over,
})

function fixture(deliver?: QueueIO['deliver']) {
  const clock = new ManualTime()
  const sent: string[] = []
  const q = createQueue(clock, {
    origin: url => inboxHookOrigin(url, []),
    deliver: deliver ?? (async job => { sent.push(job.key); return 'sent' }),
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

  test('a grant never authorizes a different sender, identity, place, action or protection', async () => {
    const { q, clock, sent } = fixture()
    q.offer(offer())
    await q.approve(1, { repeat: true })
    clock.advance(60_001)
    const changes: Partial<Proposal>[] = [
      { actor: user('ren') }, { conversation: 'd2' }, { identity: 'another' }, { adapter: 'p2p:b' },
      { action: { kind: 'send', value: 'Other' } }, { protection: 'Plain' }, { rule: '2' }, { kind: 'reply' },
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
      'http://example.com/h', 'https://localhost/h', 'https://internal.local/h',
      'https://127.0.0.1/h', 'https://[::1]/h', 'https://0x7f000001/h', 'https://user@example.com/h',
      'https://example.com/h?token=x', 'https://example.com/h#x', 'https://example.com:8443/h',
      'https://example.com/', 'https://home.example.com/h',
    ]) expect(inboxHookOrigin(Secret.of(address), ['https://home.example.com'])).toBeNull()
  })

  test('only the fixed event leaves, and the secret path stays outside all snapshots', async () => {
    const secret = Secret.of('https://events.example.com/hidden')
    const calls: RequestInit[] = []
    const { q } = fixture(async (_job, url, signal) => {
      if (!url) return 'failed'
      return await deliverInboxHook(url, [], signal, async (_input, init = {}) => {
        calls.push(init)
        return new Response(null, { status: 204 })
      }) ? 'sent' : 'failed'
    })
    q.offer(offer('a', { action: { kind: 'webhook', value: 'builds' } }))
    await q.approve(1, { repeat: true, url: secret })
    expect(calls[0]).toMatchObject({
      method: 'POST', credentials: 'omit', redirect: 'error', cache: 'no-store',
      referrerPolicy: 'no-referrer', body: '{"event":"inbox.match"}',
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
      plugin: 'calendar', action: 'remind', label: 'Create reminder', allowed: () => allowed,
      notify: async (event: string) => { events.push(event) },
    }
    const stop = registerInboxAction(account, endpoint)
    const receipt = inboxActionOf(account, 'calendar.remind')!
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
  })
})
