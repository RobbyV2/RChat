import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import type { ReactNode } from 'react'
import {
  LetterList,
  rowFromConversation,
  rowFromSummary,
  type LetterRow,
} from '../../components/letters/letter_list'
import {
  MailFolders,
  MailToolbar,
  FOLDERS,
  filterRows,
} from '../../components/letters/mail_folders'
import { AccountProvider } from '../client/react'
import { nextLetter } from '../letters/mail_folders'
import { LetterMailbox } from '../letters/mailbox'
import { testAccount } from './test_account'

const skip = () => {}
const draw = (node: ReactNode) =>
  renderToStaticMarkup(
    <AccountProvider session={testAccount('reader', 'https://reader.test')}>{node}</AccountProvider>
  )
const summary = {
  cid: 'trip',
  author: 'zoë@travel.test',
  subject: 'Weekend itinerary',
  snippet: 'Meet at the café',
  last_at: 1797200000,
  unread: true,
  snooze_until: null,
  follow_up_at: null,
  labels: ['Friends'],
  count: 3,
  folder: 'inbox',
}
const attached = { ...summary, has_files: true, pinned: true, muted: true }
const weekend = rowFromSummary(attached)
const follow: LetterRow = {
  ...rowFromSummary(summary),
  cid: 'tomorrow',
  unread: false,
  followUpAt: 10,
}

test('search joins terms across visible fields, keeps server order and combines with each filter', () => {
  const rows = [follow, weekend]
  expect(filterRows(rows, '  Zoe friends CAFE itinerary ')).toEqual(rows)
  expect(filterRows(rows, 'weekend', 'attachments')).toEqual([weekend])
  expect(filterRows(rows, 'friends', 'follow-up')).toEqual([follow])
  expect(filterRows(rows, '', 'unread')).toEqual([weekend])
  expect(filterRows(rows, '', 'pinned')).toEqual([weekend])
  expect(filterRows(rows, 'elsewhere', 'unread')).toEqual([])
  expect(filterRows([{ ...follow, snippet: 'attachment.jpg' }], '', 'attachments')).toEqual([])
  expect(
    filterRows([{ ...follow, people: ['p2p~opaque-token', 'blind:opaque-token'] }], 'opaque-token')
  ).toEqual([])
})

test('a wide mailbox exposes enabled folders, named draft counts and one primary compose action', () => {
  const html = draw(
    <MailFolders
      folder="archive"
      active="drafts"
      onFolder={skip}
      onCompose={skip}
      onOffline={skip}
      onDraft={skip}
      onScheduled={skip}
      onRules={skip}
      draftCount={105}
    />
  )
  expect(html).toContain('aria-label="Letter folders"')
  expect(html.match(/data-mail-drop="[^"]+"/g)).toEqual([
    'data-mail-drop="inbox"',
    'data-mail-drop="archive"',
    'data-mail-drop="trash"',
  ])
  expect(html.match(/data-letter-compose=/g)).toHaveLength(1)
  expect(html).toContain('New letter')
  for (const key of [...Object.keys(FOLDERS), 'offline', 'drafts', 'scheduled', 'rules'])
    expect(html).toContain('data-letter-folder="' + key + '"')
  expect(html).toMatch(/<button[^>]*data-letter-folder="drafts"[^>]*aria-current="page"/)
  expect(html).toContain('99+')
  expect(html).toContain('105')
  const basic = draw(<MailFolders folder="inbox" onCompose={skip} onFolder={skip} />)
  for (const key of ['offline', 'drafts', 'scheduled', 'rules'])
    expect(basic).not.toContain('data-letter-folder="' + key + '"')
})

test('compact controls reflow independently and keep the closed chooser out of the tab order', () => {
  const html = draw(
    <>
      <MailFolders compact folder="requests" onCompose={skip} onFolder={skip} />
      <MailToolbar
        folder="requests"
        query={'R'.repeat(300)}
        onQuery={skip}
        onFilter={skip}
        filter="pinned"
        onClose={skip}
        onRefresh={skip}
      />
    </>
  )
  expect(html).toMatch(/<button[^>]*data-letter-folders=""[^>]*aria-expanded="false"/)
  expect(html).toContain('Requests')
  expect(html).not.toContain('data-letter-folder="trash"')
  expect(html.match(/flex-wrap/g)?.length ?? 0).toBeGreaterThanOrEqual(3)
  expect(html).toMatch(/<button[^>]*data-letter-compose=""[^>]*min-w-0 max-w-full/)
  expect(html).toContain('min-w-0 wrap-anywhere')
  expect(html).toContain('grow basis-32')
  expect(html).toContain('aria-label="Search loaded letters"')
  expect(html).toContain('aria-label="Filter letters"')
  expect(html).toContain('Remove filter')
  expect(html).toContain('Pinned')
  expect(html).toContain('aria-label="Refresh letters"')
  expect(html).toContain('aria-label="Close letters"')
  expect(html).not.toContain('overflow-y-auto')
})

test('the reader selection identifies a single list tab stop and a separate usable pin control', () => {
  const html = draw(
    <LetterList rows={[follow, weekend]} selected={weekend.cid} onPin={skip} onOpen={skip} />
  )
  const buttons = html.match(/<button[^>]*data-letter-id="[^"]+"[^>]*>/g) ?? []
  expect(buttons).toHaveLength(2)
  expect(buttons[0]).toContain('tabindex="-1"')
  expect(buttons[1]).toContain('aria-current="true"')
  expect(buttons[1]).toContain('tabindex="0"')
  expect(buttons[1]).toContain('aria-keyshortcuts=')
  expect(html).toContain('aria-label="Pin letter"')
  expect(html).toContain('aria-label="Unpin letter"')
  expect(html.match(/Has attachments/g)).toHaveLength(1)
  for (const word of [
    'zoë@travel.test',
    'Weekend itinerary',
    'Meet at the café',
    'Unread',
    'Pinned',
    'Muted',
    'Friends',
    'Follow up now',
    '<time',
  ])
    expect(html).toContain(word)
})

test('Sent keeps each copy’s actual folder and pending requests and trash cannot be pinned', () => {
  const rows = ['requests', 'trash', 'inbox'].map(folder =>
    rowFromSummary({ ...summary, folder, cid: folder })
  )
  expect(rows.map(row => row.folder)).toEqual(['requests', 'trash', 'inbox'])
  expect(rows.map(row => row.request)).toEqual([true, false, false])
  const html = draw(<LetterList rows={rows} onOpen={skip} onPin={skip} />)
  expect(html.match(/aria-label="Pin letter"/g)).toHaveLength(1)
})

test('row navigation respects boundaries, modifiers, native activation and the rendered page height', () => {
  const key = (key: string, at = 4, mods = {}) =>
    nextLetter(
      { key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...mods },
      at,
      12,
      5
    )
  for (const down of ['ArrowDown', 'j']) expect(key(down)).toBe(5)
  for (const up of ['ArrowUp', 'k']) expect(key(up)).toBe(3)
  expect(key('Home')).toBe(0)
  expect(key('End')).toBe(11)
  expect(key('ArrowUp', 0)).toBe(0)
  expect(key('j', 11)).toBe(11)
  expect(key('PageUp')).toBe(0)
  expect(key('PageDown')).toBe(9)
  for (const mod of ['metaKey', 'ctrlKey', 'shiftKey', 'altKey'])
    expect(key('j', 4, { [mod]: true })).toBeNull()
  for (const other of ['Enter', ' ', 'Tab', 'Escape', 'c']) expect(key(other)).toBeNull()
})

test('blind and hidden recipients, removed messages and unopened attachments stay out of rows', () => {
  const mailbox = new LetterMailbox()
  const author = 'alex@travel.test'
  const sent = mailbox.send(author, {
    to: ['reader@reader.test'],
    cc: [],
    bcc: ['private@other.test'],
    subject: 'Train',
    body: 'Platform three',
  })
  const conversation = mailbox.view(author, sent.cid)!
  const first = {
    ...conversation.nodes[0],
    mixedFiles: [{ name: 'train.pdf', size: 4, root: 'example' }],
  }
  const project = (patch: Partial<typeof first>) =>
    rowFromConversation({
      ...conversation,
      nodes: [
        { ...first, ...patch },
        { ...first, author: 'secret@other.test', hidden: true, subject: 'Hidden', body: 'Secret' },
      ],
    })
  const row = project({})
  expect(row.people).toEqual([author])
  expect(row.count).toBe(1)
  expect(row.hasFiles).toBe(true)
  expect(row.snippet).toBe('Platform three')
  for (const patch of [{ request: true }, { hidden: true }, { removed: true }, { opened: null }])
    expect(project(patch).hasFiles).toBe(false)
  const locked = project({ opened: null })
  expect(locked.snippet).toBe('')
  expect(locked.subject).toBe('Sealed letter')
  expect(project({ removed: true }).snippet).toBe('')
  const html = draw(
    <LetterList
      rows={[row, { ...locked, cid: 'blind', people: ['p2p~hidden-token'] }]}
      onOpen={skip}
    />
  )
  for (const text of [
    'private@other.test',
    'secret@other.test',
    'Secret',
    'hidden-token',
    'train.pdf',
  ])
    expect(html).not.toContain(text)
})

test('long sender, subject and labels can shrink while invalid timestamps never reach the time formatter', () => {
  const long = 'w'.repeat(240)
  const html = draw(
    <LetterList
      rows={[
        {
          ...weekend,
          subject: long,
          labels: [long],
          people: [long],
          lastAt: Number.MAX_SAFE_INTEGER,
          followUpAt: Number.MAX_SAFE_INTEGER,
          snoozeUntil: Number.NaN,
        },
      ]}
      onOpen={skip}
    />
  )
  expect(html).toContain('@container')
  expect(html).toContain('@xl:w-1/4')
  expect(html).toContain('min-w-0 max-w-full')
  expect(html).toContain('truncate')
  expect(html).not.toContain('<time')
  expect(html).not.toContain('Invalid Date')
})
