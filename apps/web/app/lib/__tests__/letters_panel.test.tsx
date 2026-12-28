import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AccountProvider } from '../client/react'
import { draftKey, draftStorage, loadDraft, saveDraft, type StorageLike } from '../letters/drafts'
import { lettersService, type RemoteLetterThread } from '../letters/remote'
import { LettersPanel } from '../../components/letters/letters_panel'
import { MailPanes } from '../../components/letters/mail_panes'
import { paneDepth } from '../../components/letters/mail_history'
import { editorId, reopenDraft } from '../../components/letters/mail_editor'
import { testAccount } from './test_account'

const home = 'https://mail.example'
const service = lettersService(async () => {
  throw new Error('Rendering must not send mail')
})
const account = 'alice'
const memory = (): StorageLike => {
  const rows = new Map<string, string>()
  return {
    getItem: k => rows.get(k) ?? null,
    setItem: (k, v) => {
      rows.set(k, v)
    },
    removeItem: k => {
      rows.delete(k)
    },
  }
}
function panel(expanded: boolean, composeIntent = 0, composeRecipient?: string) {
  const owner = testAccount(account, home)
  const raw = memory()
  const storage = draftStorage(raw, owner.lifetime.sessionMark())
  const key = draftKey(home, account, 'new')
  const draft = {
    subject: 'Personal subject',
    to: ['untouched'],
    cc: [],
    bcc: ['private'],
    body: 'Unrelated draft',
  }
  expect(saveDraft(storage, key, draft, 1)).toBe(true)
  const html = renderToStaticMarkup(
    <AccountProvider session={owner}>
      <LettersPanel
        expanded={expanded}
        composeIntent={composeIntent}
        composeRecipient={composeRecipient}
        service={service}
        home={home}
        account={account}
        storage={raw}
        onClose={() => {}}
      />
    </AccountProvider>
  )
  expect(loadDraft(storage, key)?.body).toBe(draft.body)
  return html
}

test('the expanded mailbox has a full folder rail and a compact chooser, with one shared list and search field', () => {
  const html = panel(true)
  for (const name of [
    'inbox',
    'sent',
    'drafts',
    'requests',
    'snoozed',
    'archive',
    'trash',
    'rules',
    'offline',
    'scheduled',
  ])
    expect(html).toContain('data-letter-folder="' + name + '"')
  expect(html).toContain('data-letter-folders')
  expect(html.match(/data-letter-search/g)).toHaveLength(1)
  expect(html).toContain('New letter')
  expect(html).toContain('Filter letters')
  expect(html).toContain('Refresh letters')
  expect(html).toContain('Select a letter to read')
  expect(html).not.toContain('Personal subject')
  expect(html).not.toContain('Unrelated draft')
})

test('the Inbox embed keeps the compact search, compose and close controls, without an empty reading pane', () => {
  const html = panel(false)
  expect(html).toContain('data-letter-folders')
  expect(html).toContain('Close letters')
  expect(html).toContain('Search letters')
  expect(html.match(/data-letter-compose="/g)).toHaveLength(1)
  expect(html).not.toContain('data-letter-pane="folders"')
  expect(html).not.toContain('data-letter-pane="empty"')
})

test('an intent opens one hosted editor in the existing login and a zero intent leaves the draft closed', () => {
  const html = panel(true, 1)
  expect(html.match(/data-letter-pane="editor"/g)).toHaveLength(1)
  expect(html).toContain('Unrelated draft')
  expect(panel(true)).not.toContain('data-letter-pane="editor"')
})

test('opening a reader preserves a single scrollable list and reveals it alongside the reader only at larger container widths', () => {
  const draw = (expanded: boolean) =>
    renderToStaticMarkup(
      <MailPanes
        expanded={expanded}
        compact="Compact"
        toolbar="Search"
        rail="Folders"
        list="List"
        reader="Read"
      />
    )
  const split = draw(true)
  const stacked = draw(false)
  expect(split).toContain('@container-size/letters')
  expect(split).toContain('@5xl/letters:flex')
  expect(split).toContain('@2xl/letters:flex')
  for (const html of [split, stacked]) {
    expect(html.match(/data-letter-pane="list"/g)).toHaveLength(1)
    expect(html).toMatch(/data-letter-pane="list"[^>]*hidden min-h-0 min-w-0 overflow-y-auto/)
    expect(html).toContain('data-letter-pane="reader"')
  }
  expect(stacked).not.toContain('@2xl/letters:flex')
})

function original(): RemoteLetterThread {
  return {
    cid: 'conversation',
    folder: 'inbox',
    pinned: false,
    muted: false,
    subject: 'Original',
    unread: 0,
    snooze_until: null,
    follow_up_at: null,
    messages: [
      {
        cid: 'conversation',
        id: 'parent',
        author: 'bob',
        subject: 'Original',
        body: 'Hello',
        from: 'bob',
        parent: null,
        read: true,
        request: false,
        hidden: false,
        cc: ['dana'],
        to: ['alice'],
        reasons: 'to',
        ts: 43,
        sealed: null,
        mixed_salt: null,
      },
    ],
  }
}

function replyDraft(thread: RemoteLetterThread) {
  const storage = memory()
  const key = draftKey(home, account, 'all:parent')
  const draft = {
    to: ['bob'],
    cc: [],
    bcc: [],
    subject: 'Original',
    body: 'Saved reply',
    cid: 'conversation',
    parent: 'parent',
  }
  expect(saveDraft(storage, key, draft, 1)).toBe(true)
  const saved = loadDraft(storage, key)!
  const get = async () => thread
  const open = (signal = new AbortController().signal) =>
    reopenDraft(
      { home, account, storage, service: { ...service, get } },
      'all:parent',
      saved,
      signal
    )
  return { open, edit: () => saveDraft(storage, key, { ...draft, body: 'Replacement' }, 1) }
}

test('resuming a reply preserves the exact thread, parent and reply mode, and rejects old or disallowed copies', async () => {
  const saved = await replyDraft(original()).open()
  expect(saved).toMatchObject({ cid: 'conversation', mode: 'all', node: { id: 'parent' } })
  expect(editorId(saved)).toBe('all:parent')
  for (const change of [
    { folder: 'trash' },
    { folder: 'requests' },
    { left: true },
    { cid: 'other' },
    { messages: [] },
  ]) {
    await expect(replyDraft({ ...original(), ...change }).open()).rejects.toThrow()
  }
  for (const change of [
    { request: true },
    { hidden: true },
    { body: null },
    { mixed_salt: 'salt' },
    { reasons: 'bcc' },
    { cid: 'another' },
  ]) {
    const thread = original()
    Object.assign(thread.messages[0], change)
    await expect(replyDraft(thread).open()).rejects.toThrow()
  }
})

test('editing a draft or closing Drafts during its parent read cancels resumption', async () => {
  const current = replyDraft(original())
  const first = current.open()
  current.edit()
  await expect(first).rejects.toThrow('draft changed')
  const controller = new AbortController()
  const second = replyDraft(original()).open(controller.signal)
  controller.abort()
  await expect(second).rejects.toThrow()
})

test('back navigation only consumes a matching local mailbox entry at a known depth', () => {
  const entry = { rchatLetterPane: { key: 'this', depth: 2 } }
  expect(paneDepth(entry, 'this')).toBe(2)
  expect(paneDepth(entry, 'another')).toBeNull()
  for (const depth of [-1, '2', 3, {}, null]) {
    expect(paneDepth({ rchatLetterPane: { key: 'this', depth } }, 'this')).toBeNull()
  }
})

test('a profile compose uses the intended editable local recipient and no unrelated draft fields', () => {
  const html = panel(true, 2, 'carol')
  expect(html).toContain('data-letter-pane="editor"')
  expect(html).toContain('value="carol"')
  for (const hidden of [
    'Unrelated draft',
    'value="private"',
    'Personal subject',
    'value="untouched"',
  ])
    expect(html).not.toContain(hidden)
  for (const input of ['alice', 'mallory,carol', 'p2p:identity', 'eve@external.example']) {
    const result = panel(true, 9, input)
    expect(result).not.toContain('data-letter-pane="editor"')
    expect(result).toContain('This profile is unavailable')
  }
  expect(panel(true, 0, 'carol')).not.toContain('value="carol"')
})

test('an edited profile draft reopens as the saved standalone message without redirecting its To', async () => {
  const storage = memory()
  const id = 'to:' + '1'.repeat(32)
  const key = draftKey(home, account, id)
  const saved = { subject: 'Changed', to: ['edited'], cc: [], bcc: [], body: 'Saved text' }
  expect(saveDraft(storage, key, saved, 1)).toBe(true)
  const result = await reopenDraft(
    { service, home, account, storage },
    id,
    loadDraft(storage, key)!,
    new AbortController().signal
  )
  expect(result).toEqual({ slot: id })
  expect(editorId(result)).toBe(id)
  expect(loadDraft(storage, key)?.to).toEqual(['edited'])
})
