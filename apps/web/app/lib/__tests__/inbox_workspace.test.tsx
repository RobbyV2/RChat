import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AccountProvider } from '../client/react'
import { InboxPanel } from '../../components/inbox'
import { CodeEditor, ListEditor, move } from '../../components/inbox/editor'
import { FilterPicker, FilterSummary, FolderPicker } from '../../components/inbox/filters'
import { useSelection } from '../../components/inbox/selection'
import { InboxRows } from '../../components/inbox/rows'
import { freshRule, Rules } from '../../components/inbox/rules'
import { ReviewQueue } from '../../components/inbox/queue'
import { DEFAULT_VIEW, type InboxAdapter, type InboxEntry } from '../inbox'
import { inboxLoads } from '../inbox_list'
import { classify, clearFilter, select, senderKey } from '../inbox/mailbox'
import { defaults } from '../inbox/prefs'
import { exampleRule, newRule, parseRule } from '../inbox/program'
import { registerInboxAction } from '../plugins/inbox'
import { p2pName } from '../names'
import { user } from './fixtures'
import { testAccount } from './test_account'

const noChange = () => {}
const key = 'peer-key-never-a-name'
const entry: InboxEntry = {
  adapter: 'p2p:work',
  key: 'p2p:work:event',
  id: 1,
  kind: 'mention',
  created_at: 1,
  unread: true,
  actor: user(key, { display_name: 'Chris' }),
  emoji: null,
  role: null,
  where: { kind: 'other', label: 'P2P direct message' },
  content: 'Meet at 4',
  media: null,
  mediaSpoiler: false,
  raw: null,
}

describe('Inbox controls', () => {
  test('the panel has a search field and keyboard actions without a native select', () => {
    const account = testAccount('mail-reader')
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <InboxPanel />
      </AccountProvider>
    )
    expect(html).toContain('type="search"')
    expect(html).toContain('aria-label="Filter and sort"')
    expect(html).toContain('aria-label="Action queue"')
    expect(html).toContain('aria-label="Inbox rules"')
    expect(html).toContain('aria-label="Select notifications"')
    expect(html).not.toContain('<select')
    Object.assign(account.store.getInitialState(), { streamer: true })
    account.store.setState({ streamer: true })
    const hidden = renderToStaticMarkup(
      <AccountProvider session={account}>
        <InboxPanel />
      </AccountProvider>
    )
    expect(hidden).not.toContain('type="search"')
    expect(hidden).not.toContain('aria-label="Inbox rules"')
  })

  test('folder choices include recoverable spam and the two transports can be filtered locally', () => {
    const account = testAccount('mail-folders')
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <FolderPicker
          selected="inbox"
          custom={['folder:Work']}
          letters={[]}
          pick={noChange}
          close={noChange}
        />
        <FilterPicker
          sort="priority"
          filter={clearFilter()}
          entries={[]}
          apply={noChange}
          close={noChange}
        />
      </AccountProvider>
    )
    for (const label of [
      'Work',
      'Archive',
      'Spam',
      'Trash',
      'Starred first',
      'Direct messages',
      'P2P',
      'Hosted',
    ])
      expect(html).toContain(label)
    expect(html).not.toContain('<select')
  })

  test('a peer row keeps names, action targets and hidden spam separate from the key', () => {
    const account = testAccount('mail-contact')
    const adapter: InboxAdapter = {
      id: entry.adapter,
      canPreview: () => true,
      actorName: e => p2pName(e.actor.display_name),
      identityLabel: () => 'Work',
      load: async () => ({ entries: [entry], next: null }),
      markRead: async () => {},
      markAll: async () => {},
      open: noChange,
    }
    const inbox = inboxLoads(account.time, [adapter], DEFAULT_VIEW, () => true)
    const draw = (spam: boolean, editable = true) => {
      const letters = classify(
        [{ ...entry, content: spam ? 'https://example.com '.repeat(5) : entry.content }],
        { ...defaults(), antispam: true },
        () => true
      )
      function Rows() {
        const selection = useSelection(letters, inbox, editable, [], 'test', false)
        return (
          <InboxRows
            inbox={inbox}
            letters={letters}
            shown={letters}
            label="Test notifications"
            selection={selection.tools}
            onOpen={noChange}
            empty={null}
          />
        )
      }
      return renderToStaticMarkup(
        <AccountProvider session={account}>
          <Rows />
        </AccountProvider>
      )
    }
    const html = draw(false)
    expect(html).toContain('data-inbox-item="p2p:work:event"')
    expect(html).toContain('Chris')
    expect(html).toContain('Work')
    expect(html).toContain('Notification actions')
    expect(html).toContain('Meet at 4')
    expect(html).not.toContain(key)
    expect(draw(true)).not.toContain('https://example.com')
    expect(draw(true)).toContain('Many links')
    expect(html).toContain('aria-label="Select notification"')
    expect(html).toContain('aria-checked="false"')
    expect(draw(false, false)).not.toContain('aria-label="Select notification"')
  })

  test('picking a peer distinguishes identical names, including across identities', () => {
    const account = testAccount('mail-peers')
    const peer = { ...entry, peerSender: 'a'.repeat(64) }
    const other = {
      ...entry,
      key: 'other',
      actor: user('another-key', { display_name: 'Chris' }),
      peerSender: 'b'.repeat(64),
    }
    const elsewhere = { ...entry, key: 'home', adapter: 'p2p:home', peerSender: 'c'.repeat(64) }
    const entries = [other, peer, elsewhere]
    const letters = classify(entries, defaults(), () => true)
    const filter = { ...clearFilter(), sender: senderKey(peer) }
    const picked = select(letters, 'all', filter, 'sender')
    expect(picked.map(l => l.entry)).toEqual([peer])
    const rule = freshRule(picked[0])
    expect(rule.code).not.toContain('Chris')
    expect(rule.code).not.toContain(key)
    const parsed = parseRule(rule.code)
    if (!parsed.ok) throw new Error(parsed.message)
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <ListEditor program={parsed.program} letters={letters} change={noChange} />
        <FilterSummary filter={filter} entries={entries} />
        <FilterPicker
          filter={filter}
          sort="recent"
          entries={entries}
          apply={noChange}
          close={noChange}
        />
      </AccountProvider>
    )
    expect(html).toContain('Chris')
    expect(html).not.toContain(key)
    expect(html).not.toContain(peer.peerSender)
    expect(html).not.toContain('another-key')
    const renamed = { ...peer, actor: user(key, { display_name: 'Mina' }) }
    const applied = classify(
      [other, renamed, elsewhere],
      { ...defaults(), rules: [rule] },
      () => true
    )
    expect(applied.filter(l => l.star).map(l => l.entry)).toEqual([renamed])
  })

  test('the action picker sees only the allowed names for this account', () => {
    const account = testAccount('mail-plugins')
    const other = testAccount('mail-other')
    const off = registerInboxAction(account, {
      plugin: 'calendar',
      action: 'remind',
      label: 'Create local reminder',
      allowed: () => true,
      notify: async () => {},
    })
    const program = newRule()
    program.actions = [{ kind: 'plugin', value: '' }]
    const draw = (session: typeof account) =>
      renderToStaticMarkup(
        <AccountProvider session={session}>
          <ListEditor program={program} change={noChange} />
        </AccountProvider>
      )
    expect(draw(account)).toContain('Create local reminder')
    expect(draw(other)).not.toContain('Create local reminder')
    off()
    expect(draw(account)).toContain('No plugin actions are available')
  })

  test('both editors expose the same language and list order is immutable', () => {
    const account = testAccount('mail-rules')
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <Rules letters={[]} close={noChange} />
        <ListEditor program={newRule()} change={noChange} />
        <CodeEditor code={exampleRule} invalid={false} change={noChange} />
        <ReviewQueue close={noChange} jump={noChange} />
      </AccountProvider>
    )
    for (const text of [
      'Filter suspected spam',
      'Reset local inbox',
      'New rule',
      'Match all',
      'Exclude matches',
      'Rule code',
      'Add condition',
      'Add action',
      'Language and example',
      'Nothing waiting for review',
    ])
      expect(html).toContain(text)
    const list = ['a', 'b', 'c']
    expect(move(list, 1, 1)).toEqual(['a', 'c', 'b'])
    expect(move(list, 0, -1)).toBe(list)
    expect(list).toEqual(['a', 'b', 'c'])
  })
})
