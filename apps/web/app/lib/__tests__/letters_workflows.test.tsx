import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import type { Api } from '../api'
import { ops, type DraftView } from '../api/gen'
import { sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import { LetterComposer } from '../../components/letters/letter_composer'
import { LetterList, rowFromSummary } from '../../components/letters/letter_list'
import { LetterRulesEditor } from '../../components/letters/letter_rules'
import { ScheduledLetter } from '../../components/letters/scheduled_letters'
import { applyLetterRules, moveRule, validRule, type LetterRule } from '../letters/rules'
import { lettersService, threadView } from '../letters/remote'
import { hostedReply } from '../letters/compose'
import { testAccount } from './test_account'

const home = 'https://a.test'
const noChange = () => {}
const message = {
  to: ['bob'],
  cc: [],
  bcc: ['carol'],
  subject: 'Tomorrow',
  body: 'Bring the map',
  parent: 'root',
}
const draft: DraftView = {
  ...message,
  id: 'draft-1',
  updated_at: 500,
  send_at: 1234567890,
}

describe('hosted scheduled letters', () => {
  test('rescheduling retains the private envelope, parent and revision, and cancellation compares revisions', async () => {
    const calls: unknown[][] = []
    const api = {
      call: (...args: unknown[]) => {
        calls.push(args)
        return Promise.resolve({ ok: true })
      },
    } as unknown as Api
    const service = lettersService(request => sendTo({ api }, request))
    await service.schedule!(message, 1_800_000_000_930, draft)
    await service.cancelScheduled!(draft)
    expect(calls).toEqual([
      [
        ops.letters_draft_save,
        { path: { id: 'draft-1' }, body: { ...draft, send_at: 1_800_000_000 } },
      ],
      [ops.letters_draft_delete, { path: { id: 'draft-1' }, query: { updated_at: 500 } }],
    ])
    await expect(
      service.schedule!({ ...message, sealed: true }, 1_800_000_000_000)
    ).rejects.toThrow()
    expect(calls).toHaveLength(2)
  })

  test('a scheduled reply opens the server revision and cannot send immediately or touch a tab draft', () => {
    const forbidden = () => {
      throw new Error('touched local storage')
    }
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('alice', home)}>
        <LetterComposer
          account="alice"
          home={home}
          draftId="scheduled:draft-1"
          storage={{ getItem: forbidden, setItem: forbidden, removeItem: forbidden }}
          initial={message}
          reschedule={1_800_000_000_000}
          onSchedule={async () => {}}
          onClose={noChange}
        />
      </AccountProvider>
    )
    expect(html).toContain('Edit scheduled letter')
    expect(html).toContain('Save and schedule')
    expect(html).toContain('This is a reply')
    expect(html).toContain('Bring the map')
    expect(html).toContain('value="carol"')
    expect(html).not.toContain('type="submit"')
    expect(html).not.toContain('Seal this letter')
    expect(html).not.toContain('Record voice message')
  })

  test('the Scheduled list explains undelivered mail and omits Bcc details from previews', () => {
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('alice', home)}>
        <ScheduledLetter
          row={{ ...draft, send_at: null }}
          edit={noChange}
          remove={async () => {}}
        />
        <ScheduledLetter
          row={{ ...draft, to: [], cc: [] }}
          edit={noChange}
          remove={async () => {}}
        />
      </AccountProvider>
    )
    expect(html).toContain('Not sent')
    expect(html).toContain('Edit and reschedule')
    expect(html).toContain('Cancel send')
    expect(html).toContain('Blind copies only')
    expect(html).not.toContain('carol')
    expect(html).not.toContain(message.body)
  })
})

describe('ordered letter rules', () => {
  const rules: LetterRule[] = [
    { field: 'to', pattern: 'bob@b.test', action: 'pin', stop: false, enabled: true },
    { field: 'has_files', pattern: 'yes', action: 'mute', stop: false, enabled: true },
    { field: 'remote', pattern: 'yes', action: 'label', label: 'Trips', stop: true, enabled: true },
    { field: 'body', pattern: 'MAP', action: 'archive', stop: false, enabled: true },
  ]
  test('remote To names resolve against their origin, actions stop in order, and moves do not mutate the original', () => {
    const input = { ...message, from: 'alex@b.test', hasFiles: true }
    expect([...applyLetterRules(rules, input)]).toEqual(['pin', 'mute', 'label'])
    expect([...applyLetterRules(moveRule(rules, 2, 1), input)]).toEqual([
      'pin',
      'mute',
      'archive',
      'label',
    ])
    expect([...applyLetterRules(rules, { ...input, from: 'alex', hasFiles: false })]).toEqual([
      'archive',
    ])
    expect(validRule({ ...rules[1], pattern: 'sometimes' })).toBe(false)
    expect(validRule({ ...rules[2], label: '   ' })).toBe(false)
    expect(validRule({ ...rules[2], label: 'x'.repeat(65) })).toBe(false)
    expect(validRule({ ...rules[3], pattern: 'hi\nmap' })).toBe(false)
    expect(rules.every(validRule)).toBe(true)
  })

  test('hosted and peer rule editors offer only supported choices', () => {
    const render = (peer: boolean) =>
      renderToStaticMarkup(
        <AccountProvider session={testAccount('alice', home)}>
          <LetterRulesEditor
            initial={peer ? rules.slice(-1) : rules}
            peer={peer}
            save={async () => {}}
            close={noChange}
          />
        </AccountProvider>
      )
    const hosted = render(false)
    const peer = render(true)
    for (const html of [hosted, peer]) {
      expect(html).toMatch(/max-w-full grow basis-\d+[^>]*><label[^>]*app-target/)
      expect(html).toMatch(/flex-wrap[^>]*><button[^>]*aria-label="Move rule 1 up"/)
    }
    for (const text of [
      'To includes',
      'Has files',
      'From another instance',
      'Apply label',
      'Label name',
    ]) {
      expect(hosted).toContain(text)
      expect(peer).not.toContain(text)
    }
    const row = rowFromSummary({
      cid: 'root',
      folder: 'inbox',
      subject: 'Trip',
      snippet: '',
      last_at: 1,
      snooze_until: null,
      follow_up_at: null,
      unread: true,
      count: 1,
      labels: ['Trips'],
    })
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('alice', home)}>
        <LetterList rows={[row]} onOpen={noChange} />
      </AccountProvider>
    )
    expect(html).toContain('Trips')
  })

  test('the author sees their Bcc while other copies never display a private envelope', () => {
    const view = (reasons: string) =>
      threadView({
        cid: 'one',
        subject: message.subject,
        folder: 'inbox',
        pinned: false,
        muted: false,
        snooze_until: null,
        follow_up_at: null,
        unread: 0,
        messages: [
          {
            ...message,
            parent: null,
            sealed: null,
            mixed_salt: null,
            id: 'root',
            cid: 'one',
            author: 'alice',
            from: 'alice',
            ts: 1,
            read: true,
            hidden: false,
            request: false,
            reasons,
          },
        ],
      })
    expect(view('author').nodes[0].bcc).toEqual(['carol'])
    const author = view('author').nodes[0]
    const reply = hostedReply(home, 'alice', 'one', author, 'all')
    expect(reply.bcc).toEqual([])
    expect(reply.offerBcc).toEqual(['carol'])
    const html = renderToStaticMarkup(
      <AccountProvider session={testAccount('alice', home)}>
        <LetterComposer
          account="alice"
          home={home}
          draftId="reply"
          parent={author}
          initial={reply}
          storage={{ getItem: () => null, setItem: noChange, removeItem: noChange }}
          onSend={async () => {}}
        />
      </AccountProvider>
    )
    expect(html).toContain('Add previous Bcc recipients (1)')
    expect(html).not.toContain('value="carol"')
    expect(view('to').nodes[0].bcc).toBeNull()
    expect(view('bcc').nodes[0].bcc).toBeNull()
    expect(view('chain').nodes[0].bcc).toBeNull()
  })
})
