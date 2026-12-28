import { create } from '@bufbuild/protobuf'
import 'fake-indexeddb/auto'
import { beforeAll, expect, test } from 'bun:test'
import { isValidElement, type ReactNode } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { SealedFile } from '../../components/e2ee/sealed_file'
import { LetterView } from '../../components/letters/letter_view'
import { MediaAttachment } from '../../components/markdown_message'
import { readPage } from '../../components/offline_reader'
import { TileView } from '../../components/p2p/p2p_files'
import { RemoteAttachment } from '../../components/remote/files'
import { AudioAttachment, VoicePlayer } from '../../components/voice_note/player'
import { ctxFor } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { menuItems } from '../actions/menu'
import { sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import { ManualTime } from '../clock'
import { FILE_CHUNK } from '../e2ee/file_seal'
import {
  LetterCoreSchema,
  SealedContentSchema,
  SealedFileSchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { fileTarget, type FileMenu } from '../file_card'
import { LetterMailbox } from '../letters/mailbox'
import { sealedMail } from '../letters/sealed_mail'
import { eraseDownloads, openDownloads } from '../platform/web_downloads'
import { downloadFile } from '../remote/files'
import { hashBlob } from '../sha256'
import { isVoiceNote, PREVIEW_MAX } from '../sniff'
import {
  audioBlob,
  audioCandidate,
  duration,
  elapsedLabel,
  seekAudio,
  waveform,
} from '../voice_note/playback'
import { media, msg } from './fixtures'
import { testAccount } from './test_account'

beforeAll(registerAppActions)

const name = 'voice-20261228-112233.webm'
const file = media({ id: 'private-upload-id', filename: name, mime: 'audio/webm', size: 1200 })
const render = (account: ReturnType<typeof testAccount>, content: ReactNode) =>
  renderToStaticMarkup(<AccountProvider session={account}>{content}</AccountProvider>)

function expectPlayer(html: string) {
  expect(html).toContain('data-voice-note=""')
  expect(html).toContain('data-long-press=""')
  expect(html).toContain('aria-label="Play voice message"')
  expect(html).toContain('aria-label="Playback speed, 1×"')
  expect(html).toContain('type="range" aria-label="Seek voice message"')
  expect(html).toContain('aria-label="View transcript"')
  expect(html).not.toMatch(/autoPlay|<video|<dialog|private-upload-id/)
}

test('the voice player shares a portable name and container check with P2P and Letters', async () => {
  for (const ext of ['m4a', 'webm']) {
    const note = name.replace('webm', ext)
    expect(isVoiceNote(note)).toBe(true)
    expect(audioCandidate(note, null, PREVIEW_MAX)).toBe(true)
    for (const size of [0, -1, null, 0.5, Infinity, PREVIEW_MAX + 1])
      expect(audioCandidate(note, 'audio/webm', size)).toBe(false)
  }
  expect(isVoiceNote('voice-conference.webm')).toBe(false)
  expect(audioCandidate('song.mp3', null, 80)).toBe(true)
  expect(audioCandidate('song.webm', 'audio/webm;codecs=opus', 80)).toBe(true)
  expect(audioCandidate('song.webm', 'video/webm', 80)).toBe(false)
  expect(audioCandidate('image.png', 'audio/mpeg', 80)).toBe(false)
  const webm = new Blob([new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 0x42, 0x82, 0x84]), 'webm'])
  expect((await audioBlob(webm))?.type).toBe('audio/webm')
  const spoof = new Blob(['<html>not an audio file</html>'], { type: 'audio/webm' })
  expect(await audioBlob(spoof)).toBeNull()
  expect(await audioBlob(new Blob(['GIF89a']))).toBeNull()
  expect(await audioBlob(new Blob([webm, new Uint8Array(PREVIEW_MAX)]))).toBeNull()
})

test('waveform peaks come from the samples and have a stable silent baseline', () => {
  const samples = new Float32Array(96)
  expect(waveform(samples)).toEqual(Array(48).fill(0))
  samples.set([-0.2, 0.4, NaN, -0.1])
  const peaks = waveform(samples)
  expect(peaks.slice(0, 3)).toEqual([1, 0.5, 0])
  expect([NaN, Infinity, -1, 0, 2.75].map(duration)).toEqual([0, 0, 0, 0, 2.75])
  expect(elapsedLabel(0, 0.9)).toBe('0:00 / 0:01')
  expect(elapsedLabel(2.75, 2.75)).toBe('0:03 / 0:03')
})

test('a successful or cancelled seek never converts the clip, even after playback advances', () => {
  const clock = new ManualTime()
  const player = Object.assign(new EventTarget(), { currentTime: 0, seeking: false })
  let recovered = 0
  const recover = () => {
    recovered++
  }
  seekAudio(player, clock, 1, recover)
  expect(player.currentTime).toBe(1)
  player.dispatchEvent(new Event('seeked'))
  player.currentTime = 2
  clock.advance(1000)
  expect(recovered).toBe(0)
  const cancel = seekAudio(player, clock, 3, recover)
  player.seeking = true
  cancel()
  clock.advance(1000)
  expect(recovered).toBe(0)
  // WebKit can leave a replay stuck seeking, or ignore a paused seek.
  seekAudio(player, clock, 0, recover)
  clock.advance(1000)
  player.seeking = false
  seekAudio(player, clock, 3, recover)
  player.currentTime = 0
  clock.advance(1000)
  expect(recovered).toBe(2)
  expect(clock.pending).toBe(0)
})

test('hosted notes show controls without loading bytes and honor preview, spoiler and removal gates', () => {
  const account = testAccount('bob')
  const initial = account.store.getInitialState()
  const draw = (over: Partial<typeof file> = {}) =>
    render(account, <MediaAttachment media={{ ...file, ...over }} own={false} postedAt={0} />)
  const html = draw()
  expectPlayer(html)
  expect(html).not.toMatch(/<audio|src=|href=/)
  expect(html).toContain('aria-label="Download ' + name + '"')
  const music = draw({ filename: 'song.mp3', mime: 'audio/mpeg' })
  expect(music).toContain('aria-label="Play audio"')
  expect(music).toContain('aria-label="View transcript"')
  expect(music).not.toContain('data-voice-note')
  for (const change of [
    { removed: true },
    { spoiler: true },
    { size: PREVIEW_MAX + 1 },
    { expires_at: 1 },
  ])
    expect(draw(change)).not.toMatch(/data-voice-note|<audio|<video|View transcript/)
  initial.settings = { ...initial.settings, asset_previews: false }
  expect(draw()).toContain('data-file-card')
  expect(draw()).not.toContain('View transcript')
})

test('the hosted loader uses the current server grant and abort signal only when invoked', async () => {
  const account = testAccount('bob')
  account.store.getInitialState().view = { kind: 'channel', server: 'club', channelId: 1 }
  const reads: unknown[] = []
  account.api.mediaBlob = async (...args) => {
    reads.push(args)
    return new Blob(['ID3audio'])
  }
  type Loader = { load(signal: AbortSignal): Promise<Blob | null> }
  let load!: Loader['load']
  function Host() {
    const node = MediaAttachment({ media: file, own: false, postedAt: 0 })
    if (!isValidElement<Loader>(node) || node.type !== VoicePlayer)
      throw new Error('Missing loader')
    load = node.props.load
    return null
  }
  render(account, <Host />)
  expect(reads).toEqual([])
  const signal = new AbortController().signal
  expect((await load(signal))?.size).toBe(8)
  expect(reads).toEqual([[file.id, 'club', signal, PREVIEW_MAX]])
})

test('remote attachments use a bounded message download and keep spoiler names and IDs private', async () => {
  const account = testAccount('bob')
  const host = 'holder.test'
  const draw = (spoiler: boolean) =>
    render(account, <RemoteAttachment host={host} message={7} media={{ ...file, spoiler }} />)
  const html = draw(false)
  expectPlayer(html)
  expect(html).not.toMatch(/<audio|holder\.test|href=/)
  expect(draw(true)).not.toMatch(/data-voice-note|voice-2026|View transcript/)
  const signal = account.lifetime.sessionMark()
  let issued: unknown
  account.api.call = (async (_: unknown, args: unknown) => {
    issued = args
    return new Response('12345')
  }) as typeof account.api.call
  const result = await sendTo(account, downloadFile(host, 7, signal, 5))
  expect(issued).toEqual({ path: { host, id: 7 }, signal })
  expect(result.size).toBe(5)
  await expect(sendTo(account, downloadFile(host, 7, signal, 4))).rejects.toThrow()
})

test('offline playback is limited to files present on this device and never offers a provider', async () => {
  const account = testAccount('bob')
  const owner = {
    username: 'bob',
    shared: false as const,
    instance: 'saved-voice',
    device: 'home',
    origin: 'https://instance.test',
    signal: account.lifetime.sessionMark(),
  }
  const store = await openDownloads(owner)
  try {
    const empty = await store.start(
      { scope: 'c:1', server: 'club', label: 'general', sensitive: false },
      1,
      PREVIEW_MAX,
      null
    )
    const blob = new Blob(['ID3Audio'])
    const hash = await hashBlob(blob)
    const media = { ...file, size: blob.size }
    const saved = await store.append(
      empty,
      [msg(1, { media }), msg(2, { media }), msg(3, { media: { ...media, spoiler: true } })],
      null,
      2,
      [
        { id: 1, blob, hash },
        { id: 3, blob, hash },
      ]
    )
    const page = await readPage(store, saved, '', undefined, owner.signal)
    expect([...page.audio]).toEqual([1])
    let loaded = false
    const html = render(
      account,
      <AudioAttachment
        offline
        name={name}
        size={blob.size}
        busy={false}
        save={() => {}}
        load={() => {
          loaded = true
          return store.file(saved, 1)
        }}
      />
    )
    expect(html).toContain('aria-label="Play voice message"')
    expect(html).toContain('aria-label="Save ' + name + '"')
    expect(html).not.toMatch(/transcript|<audio|src=|href=/i)
    expect(loaded).toBe(false)
    const cleared = await store.clearFiles(saved)
    expect((await readPage(store, cleared!, '', undefined, owner.signal)).audio.size).toBe(0)
    await expect(store.fileIds(saved, [1])).rejects.toThrow()
  } finally {
    store.close()
    await eraseDownloads(owner)
  }
})

test('a P2P note plays only from a checked local container and retains the save action', () => {
  const account = testAccount('bob')
  const draw = (type: string | null, spoiler = false) =>
    render(
      account,
      <TileView
        att={{ name, mime: 'audio/webm', h: 'hash', blocks: 1, size: 1200, dur: 8500, spoiler }}
        v={{
          state: 'done',
          got: 1200,
          total: 1200,
          holders: 0,
          type,
          error: null,
          own: false,
          paused: null,
        }}
        canFetch
        own={false}
        url="blob:local-audio"
        thumb={null}
        save={() => {}}
        get={() => {}}
        cancel={() => {}}
      />
    )
  // The content-addressed store labels shared containers without consulting names.
  const html = draw('video/webm')
  expectPlayer(html)
  expect(html).toContain('src="blob:local-audio" preload="metadata"')
  expect(html).toContain('0:00 / 0:09')
  expect(html).toContain('aria-label="Save ' + name + '"')
  expect(draw('video/webm', true)).not.toContain('blob:local-audio')
  expect(draw(null)).not.toContain('View transcript')
  expect(render(account, <VoicePlayer src="https://example.test/file" />)).toBe('')
})

test('sealed DMs use the inner filename and never put the key or sealed address on the player', () => {
  const account = testAccount('bob')
  const m = msg(1, {
    channel_id: null,
    dm_id: 3,
    e2ee: {
      media: media({ id: 'private-upload-id', filename: 'sealed', mime: null }),
      device: 'test',
      env: '',
      epoch: 1,
      expires_at: null,
      frank: '',
      group: '',
      sender_leaf: 0,
      timer: 0,
    },
  })
  const key = {
    name,
    size: file.size,
    mime: file.mime,
    chunk: FILE_CHUNK,
    key: 'test-inner-key',
    prefix: 'test-prefix',
    sha256: 'test-hash',
    media_id: file.id,
  }
  const html = render(account, <SealedFile m={m} file={key} />)
  expectPlayer(html)
  expect(html).not.toMatch(/test-inner-key|test-prefix|test-hash|<audio|href=/)
  expect(render(account, <SealedFile m={m} file={{ ...key, media_id: 'other' }} />)).not.toContain(
    'View transcript'
  )
})

test('mixed and sealed Letters keep request files closed, including forwarded notes', () => {
  const account = testAccount('bob', 'https://a.test')
  const box = new LetterMailbox()
  const letter = box.send('alice@a.test', {
    subject: 'Hello',
    body: 'Message',
    to: ['bob@a.test'],
    cc: [],
    bcc: [],
  })
  const conversation = box.view('bob@a.test', letter.cid)!
  const node = conversation.nodes[0]
  const draw = () =>
    render(account, <LetterView conversation={conversation} mail={sealedMail(account, 'bob')} />)
  node.mixedFiles = [{ name, size: 1200, root: 'private-file-root' }]
  expectPlayer(draw())
  expect(draw()).not.toMatch(/<audio|private-file-root/)
  node.request = true
  expect(draw()).not.toContain('View transcript')
  node.opened = {
    id: node.id,
    raw: new Uint8Array(),
    key: new Uint8Array(32),
    core: create(LetterCoreSchema),
    content: create(SealedContentSchema),
    forwarded: {
      author: 'eve@a.test',
      subject: 'Earlier',
      body: 'Snapshot',
      files: [create(SealedFileSchema, { name, size: 1200n, mime: 'audio/webm' })],
      metas: [],
    },
  }
  expect(draw()).not.toContain('View transcript')
  node.request = false
  expectPlayer(draw())
  node.removed = true
  expect(draw()).not.toContain('View transcript')
})

test('transcript menu actions recheck the owner, and a post never offers an empty filename', () => {
  const account = testAccount('bob')
  let viewed = 0
  let current: FileMenu | null = {
    name: '',
    verb: 'Download',
    download: null,
    cancel: null,
    remove: null,
    link: null,
    extra: [
      {
        kind: 'transcript',
        run: () => {
          viewed++
        },
      },
    ],
  }
  const rows = menuItems(
    ctxFor(
      account.store.getState(),
      fileTarget(() => current),
      'menu',
      account
    )
  )
  expect(rows.map(row => row.label)).toEqual(['View transcript'])
  rows[0].action?.()
  expect(viewed).toBe(1)
  current = null
  rows[0].action?.()
  expect(viewed).toBe(1)
})
