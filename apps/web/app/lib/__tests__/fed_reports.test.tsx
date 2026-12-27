import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { CaseReview } from '../../components/reports/incoming'
import { ForwardOptions } from '../../components/reports/forwarding'
import type { FedReport } from '../api/gen'
import { AccountProvider } from '../client/react'
import { LOCAL_ONLY, onlyLocalRecipient, receiptLine, type ForwardChoice } from '../fed/reports'
import type { HostStatus } from '../fed/status'
import { testAccount } from './test_account'

const host = 'writer.example'
const ready: HostStatus = { host, reachable: true, name: null, services: { reports: true } }
const empty = () => {}

test('the report forward is off, scoped to one message, and hidden for hosts that decline it', () => {
  const account = testAccount('alice')
  const draw = (status: HostStatus | null, choice: ForwardChoice = LOCAL_ONLY) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <ForwardOptions
          host={host}
          status={status}
          letter
          onlyYou
          sealed
          choice={choice}
          setChoice={empty}
        />
      </AccountProvider>
    )
  expect(LOCAL_ONLY).toEqual({ forward: false, scope: 'message', include_note: false })
  for (const status of [
    null,
    { ...ready, host: 'different.example' },
    { ...ready, reachable: false },
    { ...ready, services: { reports: false } },
  ])
    expect(draw(status)).toBe('')
  const initial = draw(ready)
  expect(initial).toContain('Also tell')
  expect(initial).toContain(host)
  expect(initial).not.toContain('checked=""')
  expect(initial).not.toContain('Include my note')
  const chosen = draw(ready, { ...LOCAL_ONLY, forward: true })
  expect(chosen).toContain('Only the reported message')
  expect(chosen).toContain('With their earlier messages')
  expect(chosen).toContain('This message went only to you')
  expect(chosen).toContain('keys for the selected messages')
  expect(chosen).toContain('Include my note')
  expect(chosen.match(/checked=""/g)).toHaveLength(2)
  expect(draw(ready, { forward: true, scope: 'earlier', include_note: true })).toContain(
    'sent as written'
  )
})

test('the identification warning only uses the recipients visible on this instance', () => {
  const only = (to: string[], cc: string[] = [], via: 'to' | 'bcc' | 'chain' = 'to') =>
    onlyLocalRecipient({ to, cc, via }, 'reader.example', 'alice')
  expect(only(['alice@reader.example', 'bob', 'carol@writer.example'])).toBe(true)
  expect(only(['ALICE@Reader.Example'], ['eve@reader.example'])).toBe(false)
  expect(only(['bob'], [], 'bcc')).toBe(true)
  expect(only(['bob', 'eve@reader.example'], [], 'bcc')).toBe(false)
  expect(only(['alice@reader.example'], [], 'chain')).toBe(false)
  expect(receiptLine('received')).toContain('received')
  expect(receiptLine('queued')).toContain('queued')
  expect(receiptLine('failed')).toContain('still filed')
})

test('case review renders only verified evidence and links to the existing account actions', () => {
  const report: FedReport = {
    id: 11,
    reference: 'ref12',
    host: 'reader.example',
    kind: 'letter',
    subject: 'bob@writer.example',
    username: 'bob',
    reason: 'spam',
    note: 'Notes here',
    status: 'open',
    action: null,
    assignee: null,
    created_at: 1700000000,
    updated_at: 1700000000,
    resolved_at: null,
    evidence: [
      { id: 'yes', kind: 'message', state: 'checked', content: 'Checked text' },
      { id: 'no', kind: 'message', state: 'not_delivered_to_you', content: 'Other recipient' },
      { id: 'none', kind: 'message', state: 'not_found', content: 'Missing content' },
    ],
  }
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('mod')}>
      <CaseReview report={report} busy={false} change={empty} />
    </AccountProvider>
  )
  for (const text of [
    'reader.example',
    'bob',
    'Notes here',
    'Checked text',
    'Not delivered to you',
    'Not found',
    'View account',
    'Resolve',
    'Dismiss',
    'Assign to me',
  ])
    expect(html).toContain(text)
  expect(html).not.toContain('Other recipient')
  expect(html).not.toContain('Missing content')
})
