import { expect, test } from 'bun:test'
import type { Evidence } from '../api/gen'
import type { ApiClient } from '../api'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedDm } from '../place/place'
import { REVEALS, SENT, reports } from '../place/reports'
import { proofMark, rowAbout } from '../reports'
import type { Message } from '../types'
import { msg, user } from './fixtures'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

const sealed = { media: null } as unknown as NonNullable<Message['e2ee']>

const inDm = (id: number, over: Partial<Message> = {}) =>
  msg(id, { dm_id: 9, channel_id: null, author: user('bob'), content: `m${id}`, ...over })

const setUp = (instanceReports = true) => {
  const account = testAccount('alice', 'https://dm-reports.test')
  const sent: unknown[] = []
  const original = account.api.call
  own(original, old => {
    account.api.call = old
  })
  account.api.call = (async (_op: unknown, args: { body?: unknown }) => {
    sent.push(args.body)
    return { id: 1 }
  }) as unknown as ApiClient['call']
  const earlier = Array.from({ length: 12 }, (_, i) =>
    inDm(i + 1, i % 2 ? { e2ee: sealed, content: '' } : {})
  )
  const reported = inDm(20, { e2ee: sealed, content: '' })
  const plain = inDm(21)
  const asked: [number, number[]][] = []
  account.store.setState(s => ({
    settings: { ...s.settings, instance_reports: instanceReports },
    messages: { d9: [...earlier, reported, plain] },
    e2eeEvidence: async (m: Message, context: readonly Message[]) => {
      asked.push([m.id, context.map(c => c.id)])
      return m.id === 20
        ? ({
            message_id: 20,
            inner: 'aW5uZXI',
            fk: 'Zms',
            context: context
              .filter(c => c.e2ee)
              .map(c => ({ message_id: c.id, inner: 'eA', fk: 'eQ' })),
          } satisfies Evidence)
        : null
    },
  }))
  const here = featureAt(reports, HostedDm.open(account, 9))
  if (isUnsupported(here)) throw new Error(here.line)
  return { account, here, sent, asked }
}

const about = (id: number) => ({ kind: 'message' as const, id: String(id), channel: '9' })

test('a DM message goes to the instance; an encrypted one with its reveal and its context', async () => {
  const { here, sent, asked } = setUp()
  expect(here.state.get()).toMatchObject({ ready: true, canReport: true, canManage: false })
  expect(here.notice(about(20))).toBe(REVEALS)
  expect(here.notice(about(21))).toBeNull()
  expect(await here.send(about(20), 'harassment', ' rude ', true)).toEqual({ ok: true, line: SENT })
  expect(asked).toEqual([[20, [3, 4, 5, 6, 7, 8, 9, 10, 11, 12]]])
  expect(sent[0]).toEqual({
    to: 'instance',
    target: { kind: 'message', id: 20 },
    form: 'message',
    reason: 'harassment',
    note: 'rude',
    context: 10,
    evidence: {
      message_id: 20,
      inner: 'aW5uZXI',
      fk: 'Zms',
      context: [4, 6, 8, 10, 12].map(id => ({ message_id: id, inner: 'eA', fk: 'eQ' })),
    },
  })
  expect(await here.send(about(21), 'spam', '', false)).toEqual({ ok: true, line: SENT })
  expect(sent[1]).toEqual({
    to: 'instance',
    target: { kind: 'message', id: 21 },
    form: 'message',
    reason: 'spam',
  })
})

test('an encrypted message this device can not open is not sent, nor a message it lost', async () => {
  const { account, here, sent } = setUp()
  account.store.setState({ e2eeEvidence: async () => null })
  expect(await here.send(about(20), 'spam', '', false)).toEqual({
    ok: false,
    error: "This message couldn't be opened on this device.",
  })
  expect(await here.send(about(99), 'spam', '', false)).toEqual({
    ok: false,
    error: 'That message is gone',
  })
  expect(sent).toEqual([])
})

test('reports to the instance turned off: nothing to report', () => {
  const { here } = setUp(false)
  expect(here.state.get().canReport).toBe(false)
})

test('proof marks: verified, a wrong sender, a changed reply, a failed check, plain', () => {
  const f = { annotation_id: null, author_mismatch: false, ping_mismatch: false, verified: true }
  expect(proofMark(f)).toMatchObject({ label: 'Verified', tone: 'primary' })
  expect(proofMark({ ...f, ping_mismatch: true })?.line).toContain('reply')
  expect(proofMark({ ...f, author_mismatch: true })).toMatchObject({
    label: 'Not verified',
    line: 'It names another sender than its author.',
  })
  expect(proofMark({ ...f, verified: false })).toMatchObject({
    label: 'Not verified',
    tone: 'error',
    line: "It doesn't match what the author's device sent.",
  })
  expect(proofMark(null)).toBeNull()
  expect(proofMark(undefined)).toBeNull()
})

test('instance report rows name what they are about', () => {
  const of = (target_kind: string) => rowAbout({ target_kind, form_label: 'Bug' })
  expect(['message', 'member', 'account', 'server', 'none'].map(of)).toEqual([
    'Message',
    'Member',
    'Account',
    'Server',
    'Bug',
  ])
})
