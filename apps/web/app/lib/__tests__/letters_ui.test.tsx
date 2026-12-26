import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterComposer, LetterList, LetterView, rowFromSummary } from '../../components/letters'
import { AccountProvider } from '../client/react'
import { draftKey, saveDraft } from '../letters/drafts'
import { LetterMailbox } from '../letters/mailbox'
import { testAccount } from './test_account'

const home = 'https://a.test'
const noChange = () => {}

describe('Letters inbox', () => {
  test('rows show the latest author, unread and flag states, message count, preview and time', () => {
    const row = rowFromSummary({
      cid: 'one',
      subject: 'Trip',
      author: 'alex@b.test',
      count: 3,
      snippet: 'Meet outside',
      last_at: 1797200000,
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
    expect(initial).not.toContain('Hidden from other recipients')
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
  })
})
