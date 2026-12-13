import { expect, test } from 'bun:test'
import {
  clipOf,
  FORWARD_FILE_UNAVAILABLE,
  forwardValue,
  parseForward,
  type ForwardClip,
} from '../forward'
import type { Attachment, Fwd } from '../p2p/content'
import type { P2pMessage } from '../p2p/dm'
import { featureAt, isUnsupported } from '../place/feature'
import { composer } from '../place/composer'
import { user, me, media, msg } from './fixtures'
import { contractWorld } from './helpers/place_contract'
import { peerServerView } from './peer_fixture'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'

const event = 'AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE'
const file: Attachment = {
  h: 'AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI',
  name: 'meeting-notes.zip',
  size: 162,
  blocks: 1,
  mime: 'application/zip',
}
const note = { name: 'Kestrel', ts: 1234, body: 'meeting notes' }
const original = { id: event, att: [file], fwd: null } as P2pMessage
const copy: P2pMessage = { ...original, att: [], fwd: { ...note, att: [file] } }

function setup(source: ForwardClip['source'] = { kind: 'direct' }) {
  const { ann, room } = contractWorld('p2pDm')
  const { account, place } = ann
  const app = ann.app!
  app.useP2p.setState({
    account: 'ann',
    chat: {
      room,
      peer: 'other',
      messages: [],
      more: false,
      loading: false,
      readSeq: 0,
      missed: [],
    },
  })
  const clip: ForwardClip = {
    id: 5,
    author: user(note.name),
    snippet: note.body,
    body: note.body,
    has_media: true,
    created_at: 1,
    p2p: true,
    ev: event,
    sent_ts: note.ts,
    source,
  }
  const saved = forwardValue(clip)
  expect(saved).not.toContain(file.h)
  expect(saved).not.toContain(file.name)
  const restored = parseForward(saved)!
  expect(restored.ev).toBe(event)
  account.store.setState({ forwardClip: restored })
  const here = featureAt(composer, place)
  if (isUnsupported(here)) throw new Error(here.line)
  const sent: Fwd[] = []
  const notices: string[] = []
  app.p2pDm.forward = async (_, msg) => {
    sent.push(msg)
    return true
  }
  app.p2pHost.toast = line => notices.push(line)
  return { account, app, restored, forward: here.at('main').forward, sent, notices }
}

test('a restored encrypted forward uses the signed row’s files, including when re-forwarding a copy', async () => {
  for (const row of [original, copy]) {
    const { app, sent, forward, account } = setup()
    app.messageAtLink = async (room, channel, ev) => {
      expect([room, channel, ev]).toEqual([null, null, event])
      return row
    }
    expect(await forward(false)).toBe(true)
    expect(sent).toEqual([{ ...note, att: [file], ev: event, src: { dm: true } }])
    expect(account.store.getState().forwardClip).toBeNull()
  }
})

test('a stopped identity or deleted source leaves its file-bearing forward unsent', async () => {
  for (const deleted of [false, true]) {
    const { app, account, forward, restored, notices, sent } = setup()
    // The isolated identity has no running engine or database reader.
    if (deleted) app.messageAtLink = async () => undefined
    expect(await forward(true)).toBe(false)
    expect(account.store.getState().forwardClip).toBe(restored)
    expect(notices).toEqual(['The original attachment is unavailable.'])
    expect(sent).toEqual([])
  }
})

test('a restored clip looks up files only with the named local identity', async () => {
  const { app, account, forward, sent } = setup({ kind: 'direct', identity: 'work' })
  const work = account.identities.add('work')!
  let mainReads = 0
  app.messageAtLink = async () => {
    mainReads++
    return original
  }
  work.messageAtLink = async () => undefined
  expect(await forward(false)).toBe(false)
  expect(mainReads).toBe(0)
  expect(sent).toEqual([])
  work.messageAtLink = async () => copy
  expect(await forward(false)).toBe(true)
  expect(mainReads).toBe(0)
  expect(sent[0].att).toEqual([file])
})

test('changing accounts, replacing the clip or closing its source while reading files cancels the send', async () => {
  const ch = 'papers'
  const room = 'source'
  for (const change of ['account', 'clip', 'source', 'destination']) {
    const { app, account, restored, forward, sent } = setup({ kind: 'p2p', room, ch })
    const source = peerServerView(room, 'A', {
      channels: [{ id: ch, name: ch, everyoneSees: true }] as never,
    })
    app.useP2p.setState({ servers: { [room]: source } })
    const lookup = Promise.withResolvers<P2pMessage>()
    let asked = false
    app.messageAtLink = async (r, c, ev) => {
      expect([r, c, ev]).toEqual([room, ch, event])
      asked = true
      return lookup.promise
    }
    const sending = forward(true)
    expect(asked).toBe(true)
    if (change === 'account') account.store.setState({ me: me('other') })
    if (change === 'clip') account.store.setState({ forwardClip: { ...restored, id: 6 } })
    if (change === 'source') app.useP2p.setState({ servers: {} })
    if (change === 'destination') app.useP2p.setState({ chat: null })
    lookup.resolve(original)
    expect(await sending).toBe(false)
    expect(sent).toEqual([])
  }
})

test('a destination that turns off files before Send cannot gain a forwarded attachment', async () => {
  const { app, account, forward, sent, notices } = setup()
  app.messageAtLink = async () => original
  account.store.setState(s => ({
    settings: { ...s.settings, asset_uploads: false, p2p_attachments: false },
  }))
  expect(await forward(false)).toBe(false)
  expect(sent).toEqual([])
  expect(notices).toEqual(["You can't send files here."])
})

test('excluding files sends a receipt without asking the identity for any file descriptors', async () => {
  const { app, account, restored, forward, sent } = setup()
  const two = [
    file,
    { ...file, name: 'secret-photo.jpg', alt: 'private description', thumb: 'private-preview' },
  ]
  let reads = 0
  app.messageAtLink = async () => {
    reads++
    return { ...original, att: two }
  }
  account.store.setState({ forwardClip: { ...restored, body: '', snippet: '' } })
  account.store.getState().setForwardAttachments(false)
  expect(await forward(false)).toBe(true)
  expect(reads).toBe(0)
  expect(sent).toEqual([{ name: note.name, body: '', ts: note.ts, ev: event, src: { dm: true } }])
  account.store.setState({ forwardClip: restored })
  expect(await forward(false)).toBe(true)
  expect(reads).toBe(1)
  expect(sent[1].att).toEqual(two)
})

function hostedSource() {
  const here = setup()
  const { account, app } = here
  const uploaded = media({
    id: '00112233445566778899aabbccddeeff',
    filename: 'private-name.png',
    size: 4,
    alt: 'private image description',
    expires_at: null,
    spoiler: true,
  })
  const msgAt = msg(64, {
    author: user('author'),
    channel_id: null,
    dm_id: 8,
    media: uploaded,
    content: '',
    created_at: 3,
  })
  const clip = clipOf(msgAt)
  const stored = forwardValue(clip)!
  for (const part of [uploaded.id, uploaded.filename, uploaded.alt!])
    expect(stored).not.toContain(part)
  account.store.setState({ forwardClip: parseForward(stored) })
  let currentMessage = msgAt
  const calls: string[] = []
  const place = { channel_id: null, dm_id: 8, thread_root_id: null, server: null, shown: null }
  answerOp(account.api, ops.message_lookup, a =>
    (async id => {
      expect(id).toBe(msgAt.id)
      calls.push('locate')
      return place
    })(a.path.id)
  )
  account.api.dmMessages = async (id, page) => {
    expect(id).toBe(8)
    expect(page).toEqual({ around: 64, limit: 1 })
    calls.push('row')
    return [currentMessage]
  }
  const bytes = new Blob(['four'], { type: 'image/png' })
  account.api.mediaBlob = async (id, server, signal, bound) => {
    expect(bound).toBe(4)
    expect(id).toBe(uploaded.id)
    expect(server).toBeUndefined()
    expect(signal?.aborted).toBe(false)
    calls.push('bytes')
    return bytes
  }
  app.p2pFiles.keepForwarded = async (key, source, valid) => {
    expect(key).toBe('room')
    expect(valid()).toBe(true)
    expect([source.file.name, source.alt, source.spoiler]).toEqual([
      uploaded.filename,
      uploaded.alt!,
      true,
    ])
    expect(await source.file.text()).toBe('four')
    calls.push('prepare')
    if (!(await source.available()) || !valid()) return null
    calls.push('keep')
    return { ...file, name: source.file.name, size: 4, spoiler: true as const, alt: source.alt }
  }
  return {
    ...here,
    clip,
    calls,
    place,
    msgAt,
    uploaded,
    bytes,
    replace: (m: typeof msgAt) => {
      currentMessage = m
    },
  }
}

test('a hosted file is fetched with its owner, rechecked, and carried by its new encrypted descriptor', async () => {
  const { forward, sent, calls, uploaded } = hostedSource()
  expect(await forward(false)).toBe(true)
  expect(calls).toEqual(['locate', 'row', 'bytes', 'prepare', 'row', 'keep'])
  expect(sent[0]).toMatchObject({
    body: '',
    name: 'author',
    ts: 3000,
    att: [{ h: file.h, name: uploaded.filename, spoiler: true, alt: uploaded.alt }],
  })
  expect(JSON.stringify(sent)).not.toContain(uploaded.id)
})

test('an excluded hosted file never fetches bytes or prepares an encrypted file', async () => {
  const { forward, account, sent, calls } = hostedSource()
  account.store.getState().setForwardAttachments(false)
  expect(await forward(false)).toBe(true)
  expect(calls).toEqual([])
  expect(sent).toEqual([{ name: 'author', ts: 3000, body: '', src: { dm: true } }])
})

test('removed, expired, device-shared and mislocated hosted media are never fetched for forwarding', async () => {
  for (const reason of ['removed', 'expired', 'device', 'wrong dm', 'other row', 'hidden server']) {
    const { forward, sent, calls, replace, uploaded, msgAt, account, notices } = hostedSource()
    if (reason === 'wrong dm') replace({ ...msgAt, dm_id: 9 })
    if (reason === 'other row') replace({ ...msgAt, id: 63 })
    if (reason === 'hidden server')
      answerOp(account.api, ops.message_lookup, async () => {
        throw new Error('not found')
      })
    if (reason === 'removed') replace({ ...msgAt, media: { ...uploaded, removed: true } })
    if (reason === 'expired') replace({ ...msgAt, media: { ...uploaded, expires_at: 0 } })
    if (reason === 'device') replace({ ...msgAt, media: { ...uploaded, kind: 'p2p' } })
    expect(await forward(true)).toBe(false)
    expect(calls).not.toContain('bytes')
    expect(notices).toContain(FORWARD_FILE_UNAVAILABLE)
    expect(sent).toEqual([])
    expect(account.store.getState().forwardClip).not.toBeNull()
  }
})

test('an in-flight hosted attachment stops when the source changes, the account changes or the draft is dismissed', async () => {
  for (const change of ['remove', 'spoiler', 'sign out', 'close', 'replace']) {
    const { forward, account, msgAt, uploaded, bytes, replace, calls, sent } = hostedSource()
    const started = Promise.withResolvers<void>(),
      gate = Promise.withResolvers<Blob>()
    account.api.mediaBlob = async () => {
      started.resolve()
      return gate.promise
    }
    const stop = new AbortController()
    const pending = forward(false, stop.signal)
    await started.promise
    expect(await forward(false)).toBe(false)
    if (change === 'remove') replace({ ...msgAt, media: null })
    if (change === 'spoiler') replace({ ...msgAt, media: { ...uploaded, spoiler: false } })
    if (change === 'sign out') account.lifetime.endSession()
    if (change === 'close') stop.abort()
    if (change === 'replace') account.store.getState().clearForward()
    gate.resolve(bytes)
    expect(await pending).toBe(false)
    expect(calls).not.toContain('keep')
    expect(sent).toEqual([])
  }
})

test('known device-shared files and missing-file notices keep their unavailable status across a clipboard reload', () => {
  const { msgAt, uploaded } = hostedSource()
  const sources = [
    { ...msgAt, media: { ...uploaded, kind: 'p2p' as const } },
    {
      ...msgAt,
      media: null,
      forward: {
        author: null,
        created_at: 4,
        source_id: 2,
        origin: null,
        dropped: 'private-missing.png',
        origin_server: null,
        origin_server_channel: null,
        origin_channel: null,
        origin_channel_id: null,
      },
    },
  ]
  for (const source of sources) {
    const stored = forwardValue(clipOf(source))
    const parsed = parseForward(stored)!
    expect(parsed.file_unavailable).toBe(true)
    expect(stored).not.toContain('private-missing.png')
  }
})

test('a file larger than the space for a new encrypted share is refused before any hosted media GET', async () => {
  const { app, forward, calls, sent, notices, account } = hostedSource()
  app.p2pFiles.shareRoom = async () => 3
  expect(await forward(false)).toBe(false)
  expect(calls).toEqual(['locate', 'row'])
  expect(sent).toEqual([])
  expect(notices).toEqual(['Not enough storage on this device to share this file.'])
  expect(account.store.getState().forwardClip).not.toBeNull()
})
