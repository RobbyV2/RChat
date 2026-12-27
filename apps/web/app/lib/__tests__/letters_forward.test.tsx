import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterComposer, LetterView } from '../../components/letters'
import { AccountProvider } from '../client/react'
import { forwardInput, selectForward, selectedQuotes } from '../letters/forward'
import { LetterMailbox } from '../letters/mailbox'
import { lettersService, threadView } from '../letters/remote'
import { ops, sendTo } from '../asks'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const home = 'https://mail.test'
const draft = { to: ['carol'], cc: [], bcc: ['private'], body: '', subject: 'Trip' }

function view() {
  const box = new LetterMailbox()
  const letter = box.send('alice@mail.test', {
    to: ['bob@mail.test'],
    cc: [],
    bcc: ['secret@mail.test'],
    subject: 'Trip',
    body: 'Meeting tomorrow.',
  })
  return box.view('alice@mail.test', letter.cid)!
}

test('a forward selects only the chosen branch and stops at withheld ancestors', () => {
  const v = view()
  const root = v.nodes[0]
  const mid = { ...root, id: 'second', parent: root.id, body: 'Read here' }
  const leaf = { ...mid, id: 'third', parent: mid.id, body: 'Here too' }
  const other = { ...mid, id: 'other', body: 'Sibling only' }
  const result = selectForward(v.cid, [root, mid, other, leaf], leaf.id)!
  expect(result.quotes.map(q => q.source)).toEqual([root.id, mid.id, leaf.id])
  expect(selectedQuotes(result, false, new Set()).map(q => q.source)).toEqual([leaf.id])
  expect(selectedQuotes(result, true, new Set([mid.id, leaf.id])).map(q => q.source)).toEqual([
    root.id,
    leaf.id,
  ])
  expect(JSON.stringify(result)).not.toContain('secret@mail.test')
  expect(JSON.stringify(result)).not.toContain('bob@mail.test')
  expect(JSON.stringify(result)).not.toContain('Sibling only')
  for (const state of [{ hidden: true }, { removed: true }, { request: true }, { opened: null }]) {
    const blocked = { ...mid, ...state }
    expect(selectForward(v.cid, [root, blocked], mid.id)).toBeNull()
    const visible = selectForward(v.cid, [root, blocked, leaf], leaf.id)!
    expect(visible.quotes.map(q => q.source)).toEqual([leaf.id])
  }
  const cycle = selectForward(v.cid, [{ ...mid, parent: leaf.id }, leaf], leaf.id)!
  expect(cycle.quotes.map(q => q.source)).toEqual([mid.id, leaf.id])
})

test('a received forward cannot turn into an empty quote, and chain readers can reply to everyone', () => {
  const v = view()
  const root = v.nodes[0]
  const quoted = selectForward(v.cid, v.nodes, root.id)!
  const node = { ...root, snapshots: quoted.quotes, body: '', via: 'chain' as const }
  expect(selectForward(v.cid, [node], node.id)).toBeNull()
  const reply = { ...root, id: 'reply', parent: node.id, body: 'A reply' }
  expect(selectForward(v.cid, [node, reply], reply.id)?.quotes.map(q => q.body)).toEqual([
    'A reply',
  ])
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('carol', home)}>
      <LetterView conversation={{ ...v, nodes: [node] }} onReply={() => {}} onForward={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('No files included.')
  expect(html).toContain('Reply all')
  expect(html).not.toContain('>Forward<')
})

test('a plain forward sends references and chosen recipients without accepting client quote text', () => {
  const v = view()
  const selected = selectForward(v.cid, v.nodes, v.nodes[0].id)!
  selected.quotes[0].body = 'Something the sender never wrote'
  expect(forwardInput(selected, draft)).toEqual({
    ...draft,
    items: [{ cid: v.cid, id: v.nodes[0].id }],
    history: false,
    files: false,
  })
  for (const state of [{ parent: 'another' }, { cid: 'another' }, { sealed: true }])
    expect(() => forwardInput(selected, { ...draft, ...state })).toThrow()
  selected.quotes[0].files = [{ name: 'sample.txt', size: 26 * 1024 * 1024, root: 'root' }]
  expect(() => forwardInput({ ...selected, includeFiles: true }, draft)).toThrow('25 MiB')
  expect(forwardInput(selected, draft).files).toBe(false)
})

test('the forward action sends one request with selected references and a fresh private envelope', async () => {
  const account = testAccount('alice', home)
  const service = lettersService(request => sendTo(account, request))
  const { cid, nodes } = view()
  const selection = selectForward(cid, nodes, nodes[0].id)!
  expect(ops.letters_forward.path).toBe('/letters/forward')
  const body = forwardInput(selection, draft)
  let sends = 0
  answerOp(account.api, ops.letters_forward, args => {
    sends++
    expect(args.body).toEqual(body)
    return { cid: 'new-root', id: 'new-root', local: [], remote: [] }
  })
  expect((await service.forward!(selection, draft)).cid).toBe('new-root')
  expect(() => service.forward!(selection, { ...draft, to: ['p2p:other'] })).toThrow()
  expect(sends).toBe(1)
})

test('the forward preview opens with a single read-only message and empty recipients', () => {
  const v = view()
  const root = v.nodes[0]
  const leaf = {
    ...root,
    parent: root.id,
    id: 'second',
    body: 'Forward this one.',
    mixedFiles: [{ name: 'private-photo.jpg', size: 360, root: 'root' }],
  }
  const selection = selectForward(v.cid, [root, leaf], leaf.id)!
  const refuseDraft = () => {
    throw new Error('A forward cannot borrow a draft')
  }
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('alice', home)}>
      <LetterComposer
        account="alice"
        draftId="forward"
        home={home}
        snapshot={selection}
        storage={{ getItem: refuseDraft, setItem: refuseDraft, removeItem: refuseDraft }}
        onSend={async () => {}}
      />
    </AccountProvider>
  )
  expect(html).toContain('Forward this one.')
  expect(html).toContain('Include files')
  expect(html).toContain('Include earlier messages')
  expect(html).toContain('Recipient lists stay private')
  for (const hidden of [
    'Meeting tomorrow.',
    'secret@mail.test',
    'bob@mail.test',
    'private-photo.jpg',
    'Send later',
    'Seal this letter',
  ])
    expect(html).not.toContain(hidden)
})

test('forwarded quotes and their files are hidden in requests and removed copies', () => {
  const quote = {
    id: 'quote',
    source: 'source',
    author: 'sender@mail.test',
    forwarder: 'bob@mail.test',
    subject: 'Proposal',
    body: 'Quote only',
    ts: 12,
    file_start: 0,
    files: [{ name: 'quote.txt', root: 'digest', size: 42 }],
  }
  const html = (request: boolean, body: string | null) => {
    const read = ops.letters_get.ok!.parse({
      cid: 'forward',
      subject: 'Trip',
      folder: 'inbox',
      unread: 0,
      left: false,
      pinned: false,
      muted: false,
      snooze_until: null,
      follow_up_at: null,
      messages: [
        {
          cid: 'forward',
          id: 'forward',
          from: 'bob',
          author: 'bob',
          to: ['alice'],
          cc: [],
          body,
          subject: 'Trip',
          parent: null,
          request,
          hidden: false,
          ts: 15,
          reasons: 'to',
          read: true,
          snapshots: [quote],
        },
      ],
    })
    if (!read.ok) throw new Error('Could not read the hosted letter')
    const conversation = threadView(read.value)
    expect(conversation.nodes[0].mixedSalt).toBeUndefined()
    expect(conversation.nodes[0].opened).toBeUndefined()
    return renderToStaticMarkup(
      <AccountProvider session={testAccount('alice', home)}>
        <LetterView conversation={conversation} />
      </AccountProvider>
    )
  }
  for (const hidden of [html(true, 'Preview'), html(false, null)]) {
    expect(hidden).not.toContain('Quote only')
    expect(hidden).not.toContain('quote.txt')
  }
  const accepted = html(false, 'Read here')
  expect(accepted).toContain('Quote only')
  expect(accepted).toContain('Forwarded by')
  expect(accepted).toContain('Written by')
  expect(accepted).toContain('saw it')
  expect(accepted).toContain('quote.txt')
})
