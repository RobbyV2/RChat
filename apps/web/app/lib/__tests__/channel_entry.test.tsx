import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelEntry, openChannelEntry } from '../../components/profile_posts/channel_entry'
import { ops } from '../api/gen'
import type { Entry } from '../channel_feed/history'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import { EMPTY_NOTIFY, setMute } from '../notify'
import { constant } from '../place/live'
import { setMasking } from '../profanity'
import { mutePosts } from '../profile_posts/mutes'
import { feedReaders } from '../profile_posts/readers'
import type { FeedPermissions } from '../profile_posts/timeline'
import { Secret } from '../secret'
import { ChannelPermBit, type Message } from '../types'
import { embed, me, media, msg, serverAnswer, summary, textChannel, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const channel = {
  ...textChannel(8),
  name: 'events',
  my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
}
const follow = {
  server: 'Orchard',
  channel: 'bulletins',
  source_id: 987654,
  follow_id: 654321,
  published_at: 20,
}

function setup() {
  const account = testAccount('reader', 'https://selected.test')
  const token = Secret.of('feed')
  account.api.setToken(token)
  const { store } = account
  store.setState(s => ({
    token,
    me: me('reader', { servers: [summary('club')] }),
    settingsLoaded: true,
    settings: { ...s.settings, profile_posts: true, social_feed: true, following: true },
    servers: { club: serverAnswer('club', { display_name: 'Local Club', channels: [channel] }) },
  }))
  const policy = constant({ profile_posts: true, social_feed: true } as FeedPermissions)
  const [reader] = feedReaders([account], () => policy).get()
  function entry(fields: Partial<Message> = {}): Entry {
    return {
      source: { server: 'club', channel: 8 },
      kind: fields.follow ? 'mirrors' : fields.published_at ? 'announcements' : 'messages',
      message: msg(42, {
        channel_id: 8,
        author: user('writer', { display_name: 'Garden writer' }),
        content: 'Seed swap',
        ...fields,
      }),
    }
  }
  const render = (fields?: Partial<Message>) => {
    Object.assign(store.getInitialState(), store.getState())
    return renderToStaticMarkup(
      <ChannelEntry reader={reader} entry={entry(fields)} close={() => {}} />
    )
  }
  return { account, store, reader, entry, render }
}

test('an announcement names the local place, author and time without rendering links or media', async () => {
  const { store, render } = setup()
  const profanityReady = await setMasking(true, async () => text => text.replaceAll('darn', '****'))
  store.setState({ profanityReady })
  const html = render({
    published_at: 21,
    content: '**Bring** darn seeds ||secret|| [details](https://away.test) ||unfinished',
    media: media({ filename: 'private.png', spoiler: true }),
    embeds: [embed(1)],
  })
  const title = html.match(/<article[^>]*aria-labelledby="([^"]+)"/)?.[1]
  expect(title).not.toBeUndefined()
  expect(html).toContain('data-feed-message="42"')
  expect(html).toContain(`<h3 id="${title}"`)
  for (const text of [
    'Local Club',
    '#events',
    'Announcement',
    'Garden writer',
    '<time',
    'Open message',
    'Bring **** seeds',
    '████',
  ])
    expect(html).toContain(text)
  expect(html).not.toMatch(
    /secret|unfinished|private.png|darn|<a\b|<img\b|<video\b|<audio\b|href=|src=/
  )
  expect(html.match(/<button\b/g)).toHaveLength(1)
  const long = render({ content: '🌱'.repeat(300) + 'tail' })
  expect(long).toContain('🌱…')
  expect(long).not.toContain('tail')
  expect(render({ content: 'private text', no_previews: true })).not.toContain('private text')
  expect(render({ content: '', media: media() })).toContain('Attachment')
  const automated = render({ author: user('@auto:4', { display_name: 'darn' }) })
  expect(automated).toContain('AUTOMATION')
  expect(automated).not.toContain('darn')
  const hidden = render({ follow: { ...follow, server: '', channel: 'hidden-label' } })
  expect(hidden).not.toContain('hidden-label')
})

test('mirror provenance is inert and opening uses the selected account and local message only', () => {
  const { account, reader, store, entry } = setup()
  const other = testAccount('reader', 'https://other.test')
  const calls: unknown[] = []
  let foreground = other
  own(client.shown, saved => (client.shown = saved))
  own(client.show, saved => (client.show = saved))
  client.shown = () => foreground
  client.show = selected => {
    calls.push(selected.conn.host)
    foreground = selected
    return true
  }
  store.setState({ openMessage: async (...args) => void calls.push(args) })
  Object.assign(store.getInitialState(), store.getState())
  const props = { reader, entry: entry({ follow }), close: () => void calls.push('closed') }
  const html = renderToStaticMarkup(
    <AccountProvider session={other}>
      <ChannelEntry {...props} />
    </AccountProvider>
  )
  for (const text of [
    'Local Club',
    '#events',
    'Seed swap',
    'Followed from',
    'Orchard',
    'bulletins',
  ])
    expect(html).toContain(text)
  expect(html).not.toMatch(/987654|654321|href=|src=|Open original/)
  expect(html.match(/<button\b/g)).toHaveLength(1)
  expect(calls).toEqual([])
  openChannelEntry(props)
  expect(foreground).toBe(account)
  expect(calls).toEqual([
    'selected.test',
    'closed',
    [42, 'push', { kind: 'channel', server: 'club', channelId: 8 }, null],
  ])
})

test('stale channel labels, hidden authors, muted sources, expiry and other sessions stay out', async () => {
  const clock = testClock(100_000)
  const { account, store, render } = setup()
  expect(render({ expires_at: 101 })).toContain('Seed swap')
  const file = media({ expires_at: 101, filename: 'hidden.png' })
  expect(render({ media: file, content: '' })).toContain('Attachment')
  clock.advance(1000)
  expect(render({ media: file, content: '' })).toBe('')
  expect(render({ media: file })).toContain('Seed swap')
  for (const fields of [{ expires_at: 101 }, { channel_id: 9 }, { dm_id: 4 }, { unreadable: true }])
    expect(render(fields)).toBe('')
  const base = store.getState()
  for (const patch of [
    { streamer: true },
    { guest: true },
    { settings: { ...base.settings, social_feed: false } },
    { staffOpen: [8] },
    { channelLabelEpoch: 1 },
    { blocked: { writer: true as const } },
    { notifyPrefs: setMute(EMPTY_NOTIFY, { kind: 'server', name: 'club' }, 'forever') },
    { servers: { club: serverAnswer('club', { channels: [{ ...channel, sensitive: true }] }) } },
  ]) {
    store.setState(patch)
    expect(render()).toBe('')
    store.setState(base, true)
  }
  expect(render()).toContain('Seed swap')
  const target = account.viewing.instanceTarget(base, 'club', 8)!
  account.viewing.markPersonally(target, true)
  expect(render()).toBe('')
  account.viewing.markPersonally(target, false)
  expect(render()).toContain('Seed swap')
  answerOp(account.api, ops.profile_posts_mute, () => ({ ok: true }))
  await mutePosts(account, 'writer', true)
  expect(render()).toBe('')
  account.lifetime.endSession()
  expect(render({ author: user('another') })).toBe('')
})

test('a refused switch or access lost during a switch or close cancels navigation', () => {
  const { reader, account, store, entry } = setup()
  const calls: string[] = []
  const props = { reader, entry: entry(), close: () => void calls.push('closed') }
  store.setState({ openMessage: async () => void calls.push('opened') })
  own(client.shown, saved => (client.shown = saved))
  own(client.show, saved => (client.show = saved))
  client.shown = () => account
  client.show = () => false
  openChannelEntry(props)
  client.show = () => {
    store.setState({ blocked: { writer: true } })
    return true
  }
  openChannelEntry(props)
  expect(calls).toEqual([])
  store.setState({ blocked: {} })
  client.show = () => true
  openChannelEntry({ ...props, close: () => account.lifetime.endSession() })
  expect(calls).toEqual([])
})
