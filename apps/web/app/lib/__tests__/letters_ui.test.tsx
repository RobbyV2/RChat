import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterComposer, LetterList, LetterView, rowFromSummary } from '../../components/letters'
import { forwardText } from '../letters/compose'
import { AccountProvider } from '../client/react'
import { MAX_BYTES, MAX_FILES, nextFileLimit } from '../letters/attachments'
import { draftKey, saveDraft } from '../letters/drafts'
import { LetterMailbox } from '../letters/mailbox'
import { checkFileBudget, nextSealedFileLimit } from '../letters/seal_files'
import { testAccount } from './test_account'

const home = 'https://a.test'
const noChange = () => {}

describe('Letters inbox', () => {
  test('a recording fits the remaining space and slot count, including padded forwarded files', () => {
    expect(nextFileLimit([{ size: MAX_BYTES - 111 }])).toBe(111)
    expect(nextFileLimit([{ size: MAX_BYTES }])).toBe(0)
    const full = Array.from({ length: MAX_FILES }, () => ({ size: 1 }))
    expect(nextFileLimit(full)).toBe(0)
    expect(nextSealedFileLimit(full)).toBe(0)
    const existing = [{ size: 1 }, { size: 80000n }]
    const size = nextSealedFileLimit(existing)
    expect(size).toBeGreaterThan(0)
    expect(() => checkFileBudget([...existing, { size }])).not.toThrow()
    expect(() => checkFileBudget([...existing, { size: size + 1 }])).toThrow()
    expect(nextSealedFileLimit([...existing, { size }])).toBe(0)
  })
  test('snoozed and due rows explain when to return and when to follow up', () => {
    const account = testAccount('bob', home)
    const now = Math.floor(account.time.now() / 1000)
    const row = {
      cid: 'one',
      subject: 'Trip',
      count: 1,
      snippet: '',
      last_at: now,
      snooze_until: null,
      follow_up_at: null,
      unread: true,
      folder: 'inbox',
    }
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterList
          rows={[
            rowFromSummary({ ...row, snooze_until: now + 800 }),
            rowFromSummary({ ...row, cid: 'two', follow_up_at: now - 60 }),
            rowFromSummary({ ...row, cid: 'three', follow_up_at: now + 100 }),
          ]}
          onOpen={noChange}
        />
      </AccountProvider>
    )
    expect(html).toContain('Snoozed until')
    expect(html).toContain('Follow up now')
    expect(html).toContain('Follow up ·')
  })
  test('rows show the latest author, unread and flag states, message count, preview and time', () => {
    const row = rowFromSummary({
      cid: 'one',
      subject: 'Trip',
      author: 'alex@b.test',
      count: 3,
      snippet: 'Meet outside',
      last_at: 1797200000,
      snooze_until: null,
      follow_up_at: null,
      pinned: true,
      muted: true,
      folder: 'inbox',
      unread: true,
    })
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('bob', home)}>
        <LetterList rows={[row]} onOpen={noChange} />
      </AccountProvider>
    )
    for (const text of [
      'Trip',
      'alex@b.test',
      'Unread',
      'Pinned',
      'Muted',
      'Meet outside',
      'messages',
      '<time',
    ])
      expect(html).toContain(text)
    expect(html).toContain('class="streamer">alex@b.test')
  })

  test('a blind copy identifies the viewer and never offers Reply all or names another blind recipient', () => {
    const mailbox = new LetterMailbox()
    const letter = mailbox.send('alex@b.test', {
      to: ['bob@a.test'],
      cc: ['carol@a.test'],
      bcc: ['dana@a.test', 'eve@a.test'],
      subject: 'Trip',
      body: 'Meet tomorrow?',
    })
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('dana', home)}>
        <LetterView conversation={mailbox.view('dana@a.test', letter.cid)!} onReply={noChange} />
      </AccountProvider>
    )
    expect(html).toContain('Bcc to you')
    expect(html).toContain('Reply')
    expect(html).not.toContain('Reply all')
    expect(html).not.toContain('eve@a.test')
    expect(html).toContain('Forward as text')
    for (const user of ['alex@b.test', 'dana@a.test']) {
      const node = mailbox.view(user, letter.cid)!.nodes[0]
      expect(forwardText(node)).toEqual({
        to: [],
        cc: [],
        bcc: [],
        subject: 'Fwd: Trip',
        body: 'Meet tomorrow?',
      })
      for (const state of [
        { request: true },
        { removed: true },
        { hidden: true },
        { opened: null },
      ])
        expect(forwardText({ ...node, ...state })).toBeNull()
    }
  })

  test('the new letter composer shows the sender and reveals copies for an existing draft', () => {
    const account = testAccount('alice', home)
    const storage = new Map<string, string>()
    const drafts = {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    }
    const render = () =>
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <LetterComposer
            account="alice"
            home={home}
            draftId="new"
            storage={drafts}
            onSend={async () => {}}
            onClose={noChange}
          />
        </AccountProvider>
      )
    const initial = render()
    expect(initial).toContain('alice@a.test')
    expect(initial).toContain('Cc / Bcc')
    expect(initial).toContain('aria-label="Record voice message"')
    expect(initial).not.toContain('Hidden from other recipients')
    expect(initial.split('<footer')[1]).not.toMatch(/<div[^>]*><\/div>/)
    saveDraft(
      drafts,
      draftKey(home, 'alice', 'new'),
      {
        to: ['bob'],
        cc: [],
        bcc: ['dana'],
        subject: 'Rehearsal',
        body: 'Tomorrow at noon',
      },
      8
    )
    const restored = render()
    expect(restored).toContain('value="dana"')
    expect(restored).toContain('Hidden from other recipients')
    expect(restored).toContain('Tomorrow at noon')
    expect(restored).toContain('Draft saved in this tab')
    expect(restored).not.toContain('Cc / Bcc')
    expect(restored).toMatch(/aria-label="Discard draft"[^>]*ml-auto/)

    // A fresh forward must never pick up unrelated addresses from a saved draft.
    const copy = renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterComposer
          account="alice"
          home={home}
          draftId="new"
          storage={drafts}
          initial={{ subject: 'Fwd: Trip', body: 'Meet tomorrow?' }}
          forwardAsText
          onSend={async () => {}}
        />
      </AccountProvider>
    )
    expect(copy).toContain('Fwd: Trip')
    expect(copy).toContain('Meet tomorrow?')
    expect(copy).toContain('Choose new recipients')
    expect(copy).not.toContain('dana')
    expect(copy).not.toContain('Tomorrow at noon')
    expect(copy).not.toContain('Record voice message')
  })
})
