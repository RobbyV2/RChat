import { expect, test } from 'bun:test'
import { useState } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { ForwardPreview, useForwardSelection } from '../../components/letters/forward'
import { LetterView, messageActions } from '../../components/letters/letter_view'
import { AccountProvider } from '../client/react'
import { MAX_BYTES } from '../letters/attachments'
import type { ForwardSelection } from '../letters/forward'
import { LetterMailbox } from '../letters/mailbox'
import type { ConversationView } from '../letters/types'
import { resetMasking, setMasking } from '../profanity'
import { testAccount } from './test_account'

const home = 'https://home.test'
const sender = 'lee@home.test'
const to = ['pat@home.test', 'jo@home.test']
const bcc = ['blind@home.test', 'private@home.test']
const noop = () => {}

function thread(who = to[0], branch = false) {
  const box = new LetterMailbox()
  const { message, cid } = box.send(sender, {
    to,
    cc: ['max@home.test'],
    bcc,
    subject: 'Schedule',
    body: 'Original message',
  })
  if (branch) {
    box.reply(to[0], message.id, 'all', { body: 'First reply' })
    box.reply(to[1], message.id, 'all', { body: 'Second reply', subject: 'Updated schedule' })
  }
  return box.view(who, cid)!
}

function render(conversation: ConversationView, account = testAccount('pat', home)) {
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <LetterView conversation={conversation} onReply={noop} onForward={noop} />
    </AccountProvider>
  )
}

test('the subject, latest message and a nonadjacent parent have local, focusable targets', () => {
  const conversation = thread(to[0], true)
  conversation.nodes[0].id = 'private-message-reference'
  for (const n of conversation.nodes.slice(1)) n.parent = conversation.nodes[0].id
  const html = render(conversation)
  expect(html).toContain('3 messages')
  expect(html).toContain('Latest message')
  expect(html).toContain('Go to parent message 1')
  expect(html).toContain('Back to subject')
  expect(html).toMatch(/<h2[^>]*tabindex="-1"[^>]*>Schedule<\/h2>/i)
  expect(html.match(/<h3/g)).toHaveLength(3)
  expect(html).toContain('Updated schedule')
  expect(html).not.toContain('private-message-reference')
  const ids = Array.from(html.matchAll(/<article[^>]*id="([^"]+)"[^>]*tabindex="-1"/gi), m => m[1])
  expect(ids).toHaveLength(3)
  expect(html).toContain(`aria-controls="${ids[0]}"`)
  expect(html).toContain(`aria-controls="${ids[2]}"`)
  expect(html).not.toContain('overflow-y-auto')
})

test('long subjects, addresses, text and attachments wrap within a single reading pane', () => {
  const conversation = thread()
  const long = 'abcdefghijklmnop'.repeat(12)
  conversation.subject = long
  Object.assign(conversation.nodes[0], {
    author: long + '@home.test',
    to: ['first', 'second', 'third', 'fourth'],
    subject: long,
    body: 'שלום\n' + long,
    mixedFiles: [{ name: long + '.txt', size: 1024, root: 'private-digest' }],
  })
  const html = render(conversation)
  expect(html).toContain('Show 2 more')
  expect(html).not.toContain('fourth')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('max-w-3xl')
  expect(html).toContain('leading-relaxed wrap-anywhere whitespace-pre-wrap')
  expect(html).toContain('dir="auto"')
  expect(html).toContain('1 KB')
  expect(html).toContain('Download')
  expect(html).not.toContain('private-digest')
  const description = html.match(
    /aria-describedby="([^"]+)"[^>]*>[^<]*<svg[^>]*lucide-download/
  )?.[1]
  expect(!!description).toBe(true)
  expect(html).toContain(`id="${description}"`)
  expect(html).toContain(long + '.txt')
  expect(html).not.toContain('<img')
})

test('blind copies stay private, and Reply all has no shortcut on a blind copy', () => {
  for (const who of [sender, to[0], bcc[0]]) {
    const view = thread(who)
    // A stray envelope on a non-author copy must never offer a disclosure.
    view.nodes[0].bcc = bcc
    const html = render(view, testAccount(who.split('@')[0], home))
    for (const addr of bcc) expect(html).not.toContain(addr)
    expect(html.includes('Show Bcc (2)')).toBe(who === sender)
    expect(html.includes('Bcc to you')).toBe(who === bcc[0])
    expect(html.includes('aria-keyshortcuts="A"')).toBe(who !== bcc[0])
    expect(html).toContain('aria-keyshortcuts="R"')
    expect(html).toContain('aria-keyshortcuts="F"')
  }
})

test('reader actions use the chosen reply and forward only its own visible branch', () => {
  const conversation = thread(to[0], true)
  const calls: string[] = []
  const props = {
    conversation,
    onReply: (id: string, mode: string) => calls.push(id + '/' + mode),
    onForward: (_node: unknown, item: ForwardSelection) => {
      calls.push(item.cid + '/' + item.quotes.map(q => q.body).join('/'))
      expect(item.includeFiles).toBeUndefined()
      expect(JSON.stringify(item)).not.toContain(bcc[0])
    },
  }
  const [, , last] = conversation.nodes
  const actions = messageActions(props, last)!
  actions.reply()
  actions.all?.()
  actions.forward?.()
  actions.text?.()
  expect(calls).toEqual([
    last.id + '/reply',
    last.id + '/all',
    conversation.cid + '/Original message/Second reply',
    last.id + '/forward',
  ])
  expect(messageActions({ conversation }, last)).toBeNull()
  expect(
    messageActions({ ...props, conversation: { ...conversation, youLeft: true } }, last)
  ).toBeNull()
  expect(messageActions(props, { ...last, via: 'bcc' })?.all).toBeUndefined()
  for (const flag of [{ opened: null }, { hidden: true }, { request: true }, { removed: true }])
    expect(messageActions(props, { ...last, ...flag })).toBeNull()
})

test('unavailable or unaccepted copies cannot reveal forwarded content or offer attachment actions', () => {
  const v = thread()
  const files = [{ name: 'restricted.txt', size: 512, root: 'hidden' }]
  const snapshots = [
    {
      author: sender,
      source: 'source',
      ts: 0,
      body: 'private quote',
      subject: 'private subject',
      files,
      file_start: 0,
    },
  ]
  for (const flag of [{ request: true }, { removed: true }, { opened: null }, { hidden: true }]) {
    const html = render({ ...v, nodes: [{ ...v.nodes[0], snapshots, mixedFiles: files, ...flag }] })
    for (const text of [
      'restricted.txt',
      'private quote',
      'private subject',
      'Message actions',
      'Download',
    ])
      expect(html).not.toContain(text)
    if (!('request' in flag)) expect(html).not.toContain('Original message')
  }
})

test('subjects, message bodies, forwards and attachment names honor personal masking', async () => {
  const account = testAccount('pat', home)
  const v = thread()
  const mask = (s: string) => s.replaceAll('sensitive', '*********')
  resetMasking()
  try {
    const profanityReady = await setMasking(true, async () => ({ text: mask, file: mask }))
    Object.assign(account.store.getInitialState(), { profanityReady })
    v.subject = 'sensitive'
    const files = [{ name: 'sensitive.txt', size: 500, root: 'root' }]
    const snapshots = [
      {
        author: sender,
        source: 'quoted',
        ts: 4,
        subject: v.subject,
        body: v.subject,
        files,
        file_start: 0,
      },
    ]
    Object.assign(v.nodes[0], { subject: v.subject, body: v.subject, snapshots })
    const html = render(v, account)
    expect(html).not.toContain('sensitive')
    expect(html.match(/data-masked-word=/g)).toHaveLength(5)
    expect(html).toContain('Written by')
    expect(html).toContain('Download')
  } finally {
    resetMasking()
  }
})

test('a forward starts with one quote and no files, with a size check before consent', () => {
  const account = testAccount('pat', home)
  function Preview({ size, allowed }: { size: number; allowed: boolean }) {
    const state = useForwardSelection({
      cid: 'one',
      quotes: [
        { author: sender, source: 'root', ts: 10, subject: '', body: 'Previous quote' },
        {
          author: to[0],
          source: 'leaf',
          ts: 12,
          subject: '',
          body: 'Chosen quote',
          files: [{ name: 'private.txt', size, root: 'root' }],
        },
      ],
    })!
    return <ForwardPreview state={state} filesAllowed={allowed} />
  }
  const preview = (size: number, allowed: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Preview size={size} allowed={allowed} />
      </AccountProvider>
    )
  const html = preview(3072, true)
  expect(html).toContain('1 message · No files')
  expect(html).toContain('1 file · 3 KB total')
  expect(html).toContain('Chosen quote')
  expect(html).not.toContain('Previous quote')
  expect(html).not.toContain('private.txt')
  expect(html).not.toContain('checked=""')
  expect(preview(1, false)).toContain('Attachments are turned off.')
  expect(preview(MAX_BYTES + 1, true)).toContain('Select fewer messages')
  expect(preview(MAX_BYTES + 1, true)).toContain('disabled=""')
})

test('file consent stays with the chosen messages and resets on a branch change', () => {
  // Render the selection through a sequence of edits in one composer instance.
  function ChangeBranch() {
    const [step, move] = useState(0)
    const quote = {
      author: sender,
      ts: 1,
      body: 'Trip',
      subject: 'Schedule',
      files: [{ name: 'map.png', root: 'digest', size: 248 }],
    }
    const state = useForwardSelection({
      cid: 'one',
      quotes: [
        { ...quote, source: 'root' },
        { ...quote, source: step < 5 ? 'first' : 'other' },
      ],
    })!
    if (step === 0) state.setFiles(true)
    if (step === 1) {
      expect(state.selection.includeFiles).toBe(true)
      state.history(true)
    }
    if (step === 2) {
      expect(state.selection.includeFiles).toBe(false)
      expect(state.selection.quotes).toHaveLength(2)
      state.setFiles(true)
    }
    if (step === 3) state.include('root', false)
    if (step === 4) {
      expect(state.selection.includeFiles).toBe(false)
      expect(state.selection.quotes).toHaveLength(1)
      state.setFiles(true)
    }
    if (step < 5) move(step + 1)
    return (
      <span>
        {state.earlier ? 'history' : 'last'}{' '}
        {state.selection.includeFiles ? 'with files' : 'without files'}
      </span>
    )
  }
  expect(renderToStaticMarkup(<ChangeBranch />)).toContain('last without files')
})
