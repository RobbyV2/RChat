import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HostedWiki, WikiHistory } from '../../components/forum/hosted_wiki'
import type { ForumRevision, PostSummary } from '../api/gen'
import { sentenceText } from '../audit'
import { AccountProvider } from '../client/react'
import { msg, serverDetail, textChannel, user } from './fixtures'
import { testAccount } from './test_account'

const post: PostSummary = {
  id: 17,
  channel_id: 1,
  title: 'Opening hours',
  author: 'writer',
  type: 'question',
  created_at: 100,
  last_activity_at: 120,
  reply_count: 1,
  tags: [],
  ups: 0,
  downs: 0,
  score: 0,
  closed: false,
  locked: false,
  archived: false,
  pinned: null,
  faq: null,
  wiki: true,
  solved: false,
  answer_id: null,
  op_deleted: false,
}

test('the audit entry names the revision only when the channel is visible', () => {
  const entry = {
    id: 5,
    action: 'message.post_revision_hide',
    actor: user('moderator'),
    staff: false,
    target: null,
    details: { revision_id: 42, channel: { id: 1, name: 'welcome', private: true } },
    hidden: false,
    created_at: 100,
  }
  expect(sentenceText(entry)).toContain('hid wiki revision #42')
  expect(sentenceText({ ...entry, hidden: true })).not.toContain('#42')
})

test('the open thread offers wiki controls to contributors, authors and moderators', () => {
  const account = testAccount('reader')
  const show = (fields: Partial<PostSummary>, moderator = false, readOnly = false) => {
    account.store.setState({
      guest: false,
      panel: { kind: 'thread', root: msg(17, { author: user('writer'), content: 'Open 9–5' }) },
      view: { kind: 'channel', server: 'test', channelId: 1 },
      servers: {
        test: serverDetail('test', {
          channels: [{ ...textChannel(1), kind: 'forum', my_perms: readOnly ? 0n : null }],
        }),
      },
    })
    Object.assign(account.store.getInitialState(), account.store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedWiki
          post={{ ...post, ...fields }}
          moderator={moderator}
          busy={false}
          change={() => {}}
        />
      </AccountProvider>
    )
  }
  const contributor = show({})
  expect(contributor).toContain('Revisions')
  expect(contributor).toContain('Edit wiki')
  expect(contributor).not.toContain('Stop wiki')
  expect(show({ wiki: false })).not.toContain('Make wiki')
  expect(show({ wiki: false, author: 'reader' })).toContain('Make wiki')
  expect(show({ locked: true, author: 'reader' })).toContain('Stop wiki')
  expect(show({ locked: true })).not.toContain('Edit wiki')
  expect(show({ closed: true })).not.toContain('Edit wiki')
  expect(show({}, false, true)).not.toContain('Edit wiki')
  expect(show({ locked: true }, true)).toContain('Edit wiki')
  expect(show({ op_deleted: true }, true)).toBe('')
})

test('history renders a safe title and body diff, with hidden text confined to moderators', () => {
  const account = testAccount('reader')
  const row: ForumRevision = {
    id: 42,
    title: 'Earlier hours',
    content: 'Weekdays\n9–5\nClosed Sundays',
    editor: 'writer',
    created_at: 100,
    hidden: false,
    current_editor: 'reader',
  }
  const show = (moderator: boolean, restore: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <WikiHistory
          post={post}
          rows={[row, { ...row, id: 41, hidden: true, content: '<script>bad()</script>' }]}
          content={'Weekdays\n8–6\nClosed Sundays'}
          moderator={moderator}
          restore={restore}
          busy={false}
          act={() => {}}
        />
      </AccountProvider>
    )
  const reader = show(false, false)
  expect(reader).toContain('Earlier hours')
  expect(reader).toContain('Opening hours')
  expect(reader).toContain('9–5')
  expect(reader).toContain('8–6')
  expect(reader.match(/Weekdays/g)).toHaveLength(1)
  expect(reader).toContain('<del')
  expect(reader).toContain('<ins')
  expect(reader).not.toContain('bad()')
  expect(reader).not.toContain('Restore')
  const author = show(false, true)
  expect(author).toContain('Restore')
  expect(author).not.toContain('Hide revision')
  const moderator = show(true, true)
  expect(moderator).toContain('&lt;script&gt;bad()')
  expect(moderator).toContain('Hidden')
  expect(moderator.match(/Hide revision/g)).toHaveLength(1)
})
