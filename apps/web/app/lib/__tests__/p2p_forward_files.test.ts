import { expect, test } from 'bun:test'
import { forwardValue, parseForward, type ForwardClip } from '../forward'
import type { Attachment, Fwd } from '../p2p/content'
import type { P2pMessage } from '../p2p/dm'
import { featureAt, isUnsupported } from '../place/feature'
import { composer } from '../place/composer'
import { user, me } from './fixtures'
import { contractWorld } from './helpers/place_contract'
import { peerServerView } from './peer_fixture'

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
