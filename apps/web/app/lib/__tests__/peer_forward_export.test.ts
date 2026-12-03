import { expect, test } from 'bun:test'
import { ApiError, type SendOpts } from '../api'
import { client } from '../client/client'
import { forwardReceiptKey, forwardValue, parseForward, type ForwardClip } from '../forward'
import { sessionStore } from '../settings'
import type { Attachment } from '../p2p/content'
import type { P2pMessage } from '../p2p/dm'
import { ChannelPermBit as bit } from '../perm_bits'
import { composer } from '../place/composer'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedDm, HostedServer } from '../place/place'
import { dmWith, me, media, msg, serverDetail, summary, textChannel, until, user } from './fixtures'
import { own } from './helpers/fixture'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const modes = ['channel', 'dm', 'channelThread', 'dmThread'] as const
const event = 'AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE'
const file: Attachment = {
  h: 'AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI',
  size: 3,
  blocks: 1,
  name: 'notes.zip',
  mime: 'application/zip',
  spoiler: true,
  thumb: 'private-thumbnail',
}
const image: Attachment = {
  h: 'AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM',
  size: 4,
  blocks: 1,
  name: 'slide.png',
  mime: 'image/png',
  alt: 'First slide',
  th: 'private-placeholder',
}

function fixture(mode: (typeof modes)[number], body = 'A note') {
  const was = client.shown()
  const account = testAccount('ann')
  const peer = createPeerFixture(account, 'ann')
  client.show(account, 'none')
  own(was, previous => client.show(previous, 'none'))
  const channel = mode === 'channel' || mode === 'channelThread'
  const thread = mode === 'channelThread' || mode === 'dmThread'
  const view = channel
    ? { kind: 'channel' as const, server: 'harbor', channelId: 12 }
    : { kind: 'dm' as const, dmId: 8 }
  const root = msg(67, { channel_id: channel ? 12 : null, dm_id: channel ? null : 8 })
  const clip = parseForward(
    forwardValue({
      source: { kind: 'direct' },
      p2p: true,
      id: 8,
      ev: event,
      has_media: true,
      body,
      snippet: body,
      author: user('private-author'),
      created_at: 1,
    })!
  ) as ForwardClip
  const key = thread ? 't67' : channel ? 'c12' : 'd8'
  const chan = {
    ...textChannel(12),
    my_perms: bit.ViewChannels | bit.SendMessages | bit.StartThreads | bit.AttachFiles,
  }
  const detail = serverDetail('harbor', { channels: [chan] })
  account.store.setState(s => ({
    settings: { ...s.settings, asset_uploads: true },
    me: me('ann', { servers: [summary('harbor')] }),
    guest: false,
    dms: [dmWith(8, user('bob'))],
    view,
    panel: thread ? { kind: 'thread', root } : null,
    servers: { harbor: detail },
    forwardClip: clip,
    outbox: {},
    messages: { [key]: [] },
  }))
  const place = channel ? HostedServer.open(account, 'harbor') : HostedDm.open(account, 8)
  const feature = featureAt(composer, place)
  if (isUnsupported(feature)) throw new Error(feature.line)
  const send = feature.at(thread ? 'thread' : 'main').forward
  const signed = { id: event, att: [], fwd: { att: [file, image] } } as unknown as P2pMessage
  let reads = 0
  const opened: string[] = []
  const uploads: {
    name: string
    place: string | null | undefined
    bytes: number[]
    type: string
  }[] = []
  const posts: { id: number; path: string; content: string; opts: SendOpts }[] = []
  peer.messageAtLink = async (room, ch, id) => {
    expect([room, ch, id]).toEqual([null, null, event])
    reads++
    return signed
  }
  peer.p2pFiles.readForExport = async (f, signal) => {
    expect(signal.aborted).toBe(false)
    opened.push(f.name)
    return new Blob([new Uint8Array(f.size).fill(f === file ? 1 : 2)])
  }
  account.api.uploadMedia = async (f, place, how) => {
    expect(how?.signal?.aborted).toBe(false)
    uploads.push({
      name: f.name,
      place,
      bytes: [...new Uint8Array(await f.arrayBuffer())],
      type: f.type,
    })
    return media({ id: 'upload-' + uploads.length })
  }
  const post =
    (path: string) =>
    async (id: number, content: string, opts: SendOpts = {}) => {
      posts.push({ id, path, content, opts })
      return msg(100 + posts.length, {
        content,
        author: user('ann'),
        channel_id: channel ? 12 : null,
        dm_id: channel ? null : 8,
        thread_root_id: thread ? 67 : null,
      })
    }
  account.api.sendChannelMessage = post('channel')
  account.api.sendDmMessage = post('dm')
  account.api.sendThreadMessage = post('thread')
  return {
    account,
    peer,
    clip,
    detail,
    chan,
    readCount: () => reads,
    opened,
    uploads,
    posts,
    send,
    signed,
    key,
  }
}

for (const mode of modes) {
  test(`confirmed export into ${mode} uploads two signed files with their destination and posts the text once`, async () => {
    const f = fixture(mode)
    expect(await f.send(true, undefined, true)).toBe(true)
    const channel = mode === 'channel' || mode === 'channelThread'
    const thread = mode === 'channelThread' || mode === 'dmThread'
    const place = channel ? 'c:12' : 'd:8'
    expect(f.uploads).toEqual([
      { name: file.name, type: file.mime, bytes: [1, 1, 1], place },
      { name: image.name, type: image.mime, bytes: [2, 2, 2, 2], place },
    ])
    const route = { id: thread ? 67 : channel ? 12 : 8, path: thread ? 'thread' : mode }
    expect(f.posts).toEqual([
      {
        ...route,
        content: 'A note',
        opts: { media_id: 'upload-1', media_spoiler: true, media_alt: undefined },
      },
      {
        ...route,
        content: '',
        opts: { media_id: 'upload-2', media_spoiler: false, media_alt: 'First slide' },
      },
    ])
    expect(f.account.store.getState().forwardClip).toBeNull()
  })

  test(`unconfirmed ${mode} never looks up peer files or attaches another draft`, async () => {
    const f = fixture(mode)
    const pending = {
      file: new File(['unrelated'], 'ordinary.png'),
      spoiler: false,
      mode: 'server' as const,
      scope: f.key,
    }
    f.account.store.setState({ pending: { [f.key]: pending } })
    await f.send(true)
    await until(() => f.posts.length === 1)
    expect(f.readCount()).toBe(0)
    expect(f.opened).toEqual([])
    expect(f.uploads).toEqual([])
    expect(f.posts[0]).toMatchObject({ content: 'A note', opts: {} })
    expect(f.account.store.getState().pending[f.key]).toBe(pending)
  })

  test(`retrying a partially accepted ${mode} export uses the same upload and skips delivered files`, async () => {
    const f = fixture(mode)
    const name =
      mode === 'channel'
        ? 'sendChannelMessage'
        : mode === 'dm'
          ? 'sendDmMessage'
          : 'sendThreadMessage'
    const initial = f.account.api[name]
    let second = 0
    f.account.api[name] = async (id, body, opts = {}) => {
      if (opts.media_id === 'upload-2') {
        second++
        if (second === 1) throw new Error('Offline')
        if (second === 2) {
          await initial(id, body, opts)
          throw new TypeError('Response lost')
        }
        throw new ApiError('This file is already attached to a message', 400)
      }
      return initial(id, body, opts)
    }
    expect(await f.send(null, undefined, true)).toBe(false)
    expect(f.account.store.getState().toast?.text).toContain('Sent 1 file')
    expect(f.account.store.getState().forwardClip).toBe(f.clip)
    expect(await f.send(null, undefined, true)).toBe(false)
    expect(await f.send(null, undefined, true)).toBe(true)
    expect(f.opened).toEqual([file.name, image.name])
    expect(f.uploads).toHaveLength(2)
    expect(f.posts.map(p => [p.content, p.opts.media_id])).toEqual([
      ['A note', 'upload-1'],
      ['', 'upload-2'],
    ])
  })
}

test('attachment-only posts require a confirmed export and retain an empty text body', async () => {
  const f = fixture('dm', '')
  await f.send(null)
  expect(f.account.store.getState().forwardClip).toBe(f.clip)
  expect(f.readCount()).toBe(0)
  expect(f.posts).toEqual([])
  expect(await f.send(null, undefined, true)).toBe(true)
  expect(f.posts.map(p => p.content)).toEqual(['', ''])
})

test('oversized signed metadata rejects all files before opening the first', async () => {
  const f = fixture('dm')
  f.account.store.setState(s => ({
    instance: { ...s.instance, limits: { ...s.instance?.limits, upload_bytes: 3 } } as NonNullable<
      typeof s.instance
    >,
  }))
  expect(await f.send(false, undefined, true)).toBe(false)
  expect(f.account.store.getState().toast?.text).toContain('limit')
  expect(f.readCount()).toBe(1)
  expect(f.opened).toEqual([])
  expect(f.uploads).toEqual([])
  expect(f.posts).toEqual([])
})

test('actual bytes that do not match the signed size cannot be uploaded', async () => {
  const f = fixture('channel')
  f.peer.p2pFiles.readForExport = async () => new Blob(['different length'])
  expect(await f.send(false, undefined, true)).toBe(false)
  expect(f.uploads).toEqual([])
  expect(f.posts).toEqual([])
})

test('stale consent, source, destination permission or size during decryption stops the upload', async () => {
  for (const change of [
    'cancel',
    'switch account',
    'replace copy',
    'change thread',
    'left room',
    'lost role',
    'lower max',
    'uploads off',
    'source deleted',
    'identity stopped',
  ]) {
    const f = fixture('channelThread')
    const controller = new AbortController()
    const start = Promise.withResolvers<void>()
    const complete = Promise.withResolvers<Blob>()
    f.peer.p2pFiles.readForExport = async () => {
      start.resolve()
      return complete.promise
    }
    const send = f.send(null, controller.signal, true)
    await start.promise
    if (change === 'cancel') controller.abort()
    if (change === 'switch account') client.show(testAccount('other'), 'none')
    if (change === 'replace copy') f.account.store.setState({ forwardClip: { ...f.clip, id: 99 } })
    if (change === 'change thread')
      f.account.store.setState({ panel: { kind: 'thread', root: msg(131) } })
    if (change === 'left room') f.account.store.setState({ me: me('ann') })
    if (change === 'lost role')
      f.account.store.setState({
        servers: { harbor: { ...f.detail, channels: [{ ...f.chan, my_perms: bit.SendMessages }] } },
      })
    if (change === 'lower max')
      f.account.store.setState(s => ({
        instance: {
          ...s.instance,
          limits: { ...s.instance?.limits, upload_bytes: 1 },
        } as NonNullable<typeof s.instance>,
      }))
    if (change === 'uploads off')
      f.account.store.setState(s => ({
        settings: { ...s.settings, asset_uploads: false, p2p_attachments: true },
      }))
    if (change === 'source deleted') f.peer.messageAtLink = async () => undefined
    if (change === 'identity stopped') f.account.identities.setAccount(null)
    complete.resolve(new Blob(['abc']))
    expect(await send).toBe(false)
    expect(f.uploads).toEqual([])
    expect(f.posts).toEqual([])
  }
})

test('a stopped upload and two simultaneous Send clicks never create a hosted post', async () => {
  const f = fixture('dmThread')
  const start = Promise.withResolvers<void>()
  const controller = new AbortController()
  let passed: AbortSignal | undefined
  f.account.api.uploadMedia = async (_file, _place, how) => {
    const signal = how?.signal
    passed = signal
    start.resolve()
    return new Promise((_, reject) =>
      signal?.addEventListener('abort', () => reject(signal.reason), { once: true })
    )
  }
  const first = f.send(null, controller.signal, true)
  await start.promise
  expect(await f.send(null, undefined, true)).toBe(false)
  f.account.store.setState({ dms: [] })
  expect(await first).toBe(false)
  expect(passed?.aborted).toBe(true)
  expect(f.posts).toEqual([])
  expect(f.account.store.getState().forwardClip).toBe(f.clip)
})

test('a freshly restored tab requires consent and resumes its destination receipt without sending the first post again', async () => {
  const storage = new Map<string, string>()
  const real = { ...sessionStore }
  own(real, before => Object.assign(sessionStore, before))
  Object.assign(sessionStore, {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  })
  const first = fixture('dm')
  const accept = first.account.api.sendDmMessage
  first.account.api.sendDmMessage = async (id, body, opts) => {
    if (opts?.media_id === 'upload-2') throw new ApiError('Retry the second transfer', 400)
    return accept(id, body, opts)
  }
  expect(await first.send(false, undefined, true)).toBe(false)
  expect(first.posts.map(m => m.opts.media_id)).toEqual(['upload-1'])
  const key = forwardReceiptKey(first.account.conn, 'ann')
  const raw = storage.get(key)!
  expect(JSON.parse(raw).places).toEqual({ d8: { sent: 1, uploaded: 'upload-2' } })
  for (const part of [
    file.name,
    file.h,
    file.thumb!,
    image.alt!,
    image.th!,
    first.clip.body!,
    'exportFiles',
  ])
    expect(raw).not.toContain(part)
  expect(forwardValue(first.clip)).not.toContain('upload-2')
  const restored = fixture('dm')
  expect(restored.clip).not.toBe(first.clip)
  expect(restored.readCount()).toBe(0)
  expect(restored.posts).toEqual([])
  expect(restored.uploads).toEqual([])
  expect(await restored.send(false, undefined, true)).toBe(true)
  expect(restored.posts.map(m => [m.content, m.opts.media_id])).toEqual([['', 'upload-2']])
  expect(restored.uploads).toEqual([])
  expect(storage.has(key)).toBe(false)

  // A new copy of the same signed row is a new forward. So is a new destination.
  const fresh = fixture('dm')
  storage.set(key, raw)
  fresh.account.store.getState().copyForwardClip(fresh.clip)
  expect(storage.has(key)).toBe(false)
  const other = fixture('channel')
  storage.set(key, raw)
  expect(await other.send(false, undefined, true)).toBe(true)
  expect(other.posts.map(m => m.content)).toEqual(['A note', ''])
})
