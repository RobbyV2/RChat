import { expect, test } from 'bun:test'
import { ops } from '../api/gen'
import { addAccount, addInstance, parseBook } from '../client/book'
import { client } from '../client/client'
import { homeActors } from '../client/home_actors'
import { switcherSession } from '../client/switch_actor'
import { liveSwitcherRows } from '../client/switcher_rows'
import { P } from '../p2p/state'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedServer, P2pRoom } from '../place/place'
import { previewEditor } from '../place/preview_editor'
import { Secret } from '../secret'
import { clearFilter } from '../server_browser/catalog'
import { browserSetting } from '../server_browser/preferences'
import { defaultLayout, type PreviewLayout } from '../server_browser/preview'
import { browserSource } from '../server_browser/source'
import { Perm, type ServerSummary } from '../types'
import { lite, me, serverAnswer, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { testAccount } from './test_account'

const summary: ServerSummary = {
  name: 'garden',
  display_name: 'Community garden',
  description: 'Seed library',
  creator: 'alice',
  is_admin: true,
  banner_color: '#007759',
  icon_image: null,
  icon_kind: 'letter',
  name_color: null,
  profiles_mode: 'all',
  timed_out_remaining: null,
  timed_out_until: null,
}
const layout: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'note', audience: 'members', text: 'Gardening group' },
    { kind: 'topics', audience: 'invite', tags: ['Tools'] },
    { kind: 'members', audience: 'members' },
    { kind: 'channel', audience: 'members', id: '12' },
    { kind: 'channel', audience: 'members', id: '13' },
  ],
}
const detail = serverAnswer('garden', {
  description: 'Unlisted description',
  my_perms: Perm.ManageServer,
  member_count: 57,
  preview: { revision: 2, layout },
  channels: [
    { ...textChannel(12), name: 'seeds' },
    { ...textChannel(13), name: 'closed', sensitive: true },
  ],
})

function fixture() {
  const alpha = testAccount('alice', 'https://garden-alpha.test')
  const beta = testAccount('alice', 'https://garden-beta.test')
  const previous = client.book.getState()
  const shown = client.shown()
  own(previous, () => {
    client.show(shown, 'none')
    client.book.setState(previous, true)
    alpha.identities.unregister('work')
    for (const account of [alpha, beta]) {
      for (const local of [null, 'main', 'work']) browserSetting.clear(account.conn, 'alice', local)
    }
  })
  let book = parseBook(null)
  for (const account of [alpha, beta]) {
    const { origin, host } = account.conn
    book = addAccount(
      addInstance(book, { origin, id: host, name: 'Same display name' }),
      origin,
      { username: 'alice', display: null, avatar: null, added: 1, connect: true, identities: [] },
      alpha.conn.origin
    )
    account.store.setState(s => ({
      token: Secret.of('fixture'),
      settings: { ...s.settings, p2p: true, member_lists: true },
      me: me('alice', { servers: [summary] }),
      servers: { other: serverAnswer('other', { description: 'Not a member' }) },
    }))
  }
  alpha.store.setState({ servers: { garden: detail } })
  client.book.setState(book, true)
  alpha.identities.setAccount('alice')
  const main = alpha.identities.get()!
  const work = alpha.identities.add('work')
  for (const peer of [main, work]) {
    peer.useP2p.setState({
      account: 'alice',
      enabled: true,
      me: peer.localId,
      name: peer === main ? 'Private' : 'Work',
      servers: {
        garden: peerServerView('garden', peer.localId, {
          name: 'Community garden',
          perms: P.ManageServer,
          about: { icon: 'letter', text: null, preview: { revision: 4, layout } },
          channels: [
            { ...peerChannelView('12', 'peer-forum', 'text'), kind: 'forum' },
            { ...peerChannelView('13', 'private-voice', 'voice'), sensitive: true },
            { ...peerChannelView('14', 'deleted', 'text'), gone: true },
          ],
        }),
        left: peerServerView('left', 'someone', { me: 'leave' }),
        invite: peerServerView('invite', 'someone', { me: 'invite' }),
        waiting: peerServerView('waiting', peer.localId, { awaitingAcl: true }),
      },
    })
  }
  const actors = homeActors(liveSwitcherRows().groups, undefined, switcherSession)
  const source = browserSource(actors, false)
  const find = (text = '') => source.get().search({ ...clearFilter, text }).items
  return { alpha, beta, main, work, source, actors, find }
}

test('the same membership on two accounts and two private identities stays separate', () => {
  const { find, source, actors } = fixture()
  expect(find()).toHaveLength(4)
  expect(new Set(find().map(card => card.key)).size).toBe(4)
  expect(new Set(find().map(card => card.account)).size).toBe(4)
  expect(find('garden-beta.test')).toHaveLength(1)
  expect(find('work #peer-forum #tools')).toHaveLength(1)
  expect(find('private-voice')).toEqual([])
  expect(find('deleted')).toEqual([])
  expect(find('closed')).toEqual([])
  expect(find('unlisted description')).toEqual([])
  expect(find('gardening')).toHaveLength(3)
  expect(find('seed library')).toHaveLength(1)
  expect(find('work')[0].mark('hidden', true)).toBeNull()
  expect(find('work')).toEqual([])
  expect(source.get().search({ ...clearFilter, focus: 'hidden' }).items).toHaveLength(1)
  const concealed = browserSource(actors, true).get()
  expect(concealed.search({ ...clearFilter, text: 'garden' }).items).toEqual([])
  for (const item of concealed.search(clearFilter).items) {
    expect(String(item.title)).toBe('Server')
    expect(item.glyph).toBeNull()
    expect(item.banner).toBeNull()
    expect(item.channels).toEqual([])
    expect(item.blocks).toEqual([])
  }
})

test('cached labels, rights, and callbacks expire with the membership or login', async () => {
  const { alpha, beta, work, find } = fixture()
  const card = find('#seeds')[0]
  expect(card.blocks.find(b => b.kind === 'members')).toEqual({ kind: 'members', count: 57 })
  alpha.store.setState(s => ({ settings: { ...s.settings, member_lists: false } }))
  expect(find('seeds')[0].blocks.some(b => b.kind === 'members')).toBe(false)
  alpha.store.setState({ channelLabelEpoch: 2 })
  expect(find('seeds')).toEqual([])
  const sibling = find('work')[0]
  work.useP2p.setState({ servers: {} })
  expect(sibling.mark('pinned', true)).toContain('no longer')
  const discovered: string[] = []
  beta.store.setState({
    discoverChannels: async name => {
      discovered.push(name)
    },
  })
  const partial = find('garden-beta')[0]
  await partial.loadDetails!()
  expect(discovered).toEqual(['garden'])
  expect(partial.mark('hidden', true)).toBeNull()
  await partial.loadDetails!()
  expect(discovered).toEqual(['garden'])
  expect(partial.mark('hidden', false)).toBeNull()
  beta.lifetime.endSession()
  await partial.loadDetails!()
  expect(discovered).toEqual(['garden'])
  expect(partial.mark('hidden', true)).toContain('no longer')
  alpha.store.setState({ guest: true })
  expect(find('garden-alpha')).toEqual([])
})

test('a channel shortcut selects its account and rechecks channel access before switching', () => {
  const { alpha, beta, find } = fixture()
  const opened: unknown[] = []
  alpha.store.setState({
    openServer: async (...args) => {
      opened.push(args)
    },
  })
  client.show(beta, 'none')
  const card = find('#seeds')[0]
  card.open('13')
  expect(client.shown()).toBe(beta)
  card.open('12')
  expect(client.shown()).toBe(alpha)
  expect(opened).toEqual([['garden', 12]])
})

test('preview shortcuts are bound to the managing identity and reject a revoked right', () => {
  const { alpha, work, main, find } = fixture()
  expect(find('garden-beta')[0].editPreview).toBeUndefined()
  const room = work.useP2p.getState().servers.garden
  const dialog: unknown[] = []
  main.p2p.openDialog = () => {
    throw new Error('Wrong identity')
  }
  work.p2p.openDialog = target => {
    dialog.push(target)
  }
  const card = find('work')[0]
  card.editPreview!()
  expect(alpha.identities.viewed()).toBe(work)
  expect(dialog).toEqual([{ kind: 'server_settings', room: 'garden', tab: 'preview' }])
  work.useP2p.setState({ servers: { garden: { ...room, perms: 0 } } })
  expect(find('work')[0].editPreview).toBeUndefined()
  card.editPreview!()
  expect(dialog).toHaveLength(1)
  alpha.store.setState({ servers: { garden: { ...detail, my_perms: 0n } } })
  expect(find('#seeds')[0].editPreview).toBeUndefined()
})

test('a replaced identity in the same local slot invalidates open previews and card actions', async () => {
  const { work, find } = fixture()
  const room = work.useP2p.getState().servers.garden
  const about = { ...room.about, preview: { revision: 4, layout: defaultLayout } }
  work.useP2p.setState({ servers: { garden: { ...room, about } } })
  const source = featureAt(previewEditor, P2pRoom.open(work, 'garden'))
  if (isUnsupported(source)) throw new Error(source.line)
  const editor = source.get()
  if ('reason' in editor) throw new Error(editor.reason)
  const card = find('work')[0]
  const actions: string[] = []
  work.p2p.openDialog = () => actions.push('open')
  work.p2pServer.setAbout = async () => {
    actions.push('save')
    return null
  }
  work.useP2p.setState({ me: 'replacement' })
  card.editPreview!()
  expect(card.mark('hidden', true)).toContain('no longer')
  await expect(editor.commit(defaultLayout)).rejects.toThrow('Reload')
  expect(actions).toEqual([])
  const next = source.get()
  if ('reason' in next) throw new Error(next.reason)
  expect(next.key).not.toBe(editor.key)
  find('work')[0].editPreview!()
  expect(actions).toEqual(['open'])
})

test('only a current manager can submit the revision from the detailed hosted card', async () => {
  const { alpha } = fixture()
  const server = HostedServer.open(alpha, 'garden')
  const source = featureAt(previewEditor, server)
  if (isUnsupported(source)) throw new Error(source.line)
  expect(source.get()).toHaveProperty('reason')
  const shown = { ...detail, channels: detail.channels.map(c => ({ ...c, sensitive: false })) }
  const calls: unknown[] = []
  answerOp(alpha.api, ops.update_server, args => {
    calls.push(args.body)
    return { ...lite('garden'), kept: 0, removed: 0 }
  })
  alpha.store.setState({
    servers: { garden: shown },
    discoverChannels: async (...args) => {
      calls.push(args)
    },
  })
  const editor = source.get()
  if ('reason' in editor) throw new Error(editor.reason)
  await editor.commit(defaultLayout)
  expect(calls).toEqual([{ preview: { revision: 2, layout: defaultLayout } }, ['garden', true]])
  alpha.store.setState({ servers: { garden: { ...shown, moderation_masked: Perm.ManageServer } } })
  expect(source.get()).toHaveProperty('reason')
  await expect(editor.commit(defaultLayout)).rejects.toThrow('Reload')
  alpha.store.setState({ servers: { garden: { ...shown, preview: { layout, revision: 3 } } } })
  await expect(editor.commit(defaultLayout)).rejects.toThrow('Reload')
  expect(calls).toHaveLength(2)
})

test('the private editor rejects partial and read-only rooms and writes through the selected identity', async () => {
  const { work } = fixture()
  const source = featureAt(previewEditor, P2pRoom.open(work, 'garden'))
  if (isUnsupported(source)) throw new Error(source.line)
  const room = work.useP2p.getState().servers.garden
  const about = { ...room.about, preview: { revision: 4, layout: defaultLayout } }
  work.useP2p.setState({ servers: { garden: { ...room, about: { ...about, partial: true } } } })
  expect(source.get()).toHaveProperty('reason')
  work.useP2p.setState({ servers: { garden: { ...room, about, readOnly: 'Unavailable' } } })
  expect(source.get()).toHaveProperty('reason')
  work.useP2p.setState({ servers: { garden: { ...room, about } } })
  const editor = source.get()
  if ('reason' in editor) throw new Error(editor.reason)
  const saved: unknown[] = []
  work.p2pServer.setAbout = async (...args) => {
    saved.push(args)
    return null
  }
  const next: PreviewLayout = { v: 1, blocks: [] }
  await editor.commit(next)
  expect(saved).toEqual([['garden', { preview: { before: about.preview, layout: next } }]])
  work.useP2p.setState({ servers: { garden: { ...room, about, perms: 0 } } })
  expect(source.get()).toHaveProperty('reason')
  await expect(editor.commit(next)).rejects.toThrow('Reload')
})
