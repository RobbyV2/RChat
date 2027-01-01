import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { MediaAttachment } from '../../components/markdown_message'
import { PinsWindow } from '../../components/pins'
import { MessageText } from '../../components/remote/chat'
import { RemoteAttachment } from '../../components/remote/files'
import { sendTo } from '../asks'
import { AccountProvider } from '../client/react'
import { downloadFile, uploadFile } from '../remote/files'
import { sendMessage } from '../remote/servers'
import { media, msg, serverAnswer, textChannel } from './fixtures'
import { testAccount } from './test_account'

const host = 'holder.test:8443'
const notice = 'File unavailable on the local copy'

test('unavailable shared uploads show just the notice in messages, pins and remote chat', () => {
  const account = testAccount('alice')
  const file = media({ id: '', removed: true, filename: notice, size: null, mime: null })
  account.store.setState({
    view: { kind: 'channel', server: 'club', channelId: 1 },
    servers: { club: serverAnswer('club', { channels: [textChannel(1)] }) },
    pins: { key: 'c1', list: [msg(42, { media: file })], failed: false },
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  for (const view of [
    <MediaAttachment key="message" media={file} own={false} postedAt={0} />,
    <RemoteAttachment key="remote" host={host} message={42} media={file} />,
  ]) {
    const html = renderToStaticMarkup(<AccountProvider session={account}>{view}</AccountProvider>)
    expect(html.replace(/<[^>]*>/g, '')).toBe(notice)
    expect(html).not.toMatch(/<button|href=|src=/)
  }
  const pinned = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PinsWindow />
    </AccountProvider>
  )
  expect(pinned).toContain(notice)
  expect(pinned).not.toContain('Attachment removed')
})

test('ordinary removals keep expiry text and never expose original filenames in remote chat', () => {
  const account = testAccount('alice')
  const expired = media({ filename: notice, removed: true, expires_at: 3600 })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <MediaAttachment media={expired} own={false} postedAt={0} />
      <RemoteAttachment
        host={host}
        message={12}
        media={media({ id: '', removed: true, filename: 'private.txt' })}
      />
    </AccountProvider>
  )
  expect(html).toContain('was removed after')
  expect(html).toContain('Attachment unavailable')
  expect(html).not.toContain('private.txt')
})

test('uploads name the channel and sends carry only the hosted receipt', async () => {
  const account = testAccount('alice')
  const signal = account.lifetime.sessionMark()
  const requests: unknown[] = []
  const file = new File(['hello'], 'hello.txt', { type: 'text/plain' })
  const id = 'ab'.repeat(16)
  account.api.call = (async (_: unknown, args: unknown) => {
    requests.push(args)
    return requests.length === 1 ? { id } : msg(12)
  }) as typeof account.api.call
  const receipt = await sendTo(account, uploadFile(host, 7, file, signal))
  await sendTo(account, sendMessage(host, 7, null, '', signal, receipt))
  await sendTo(account, sendMessage(host, 7, 11, 'reply', signal, receipt))
  expect(requests[0]).toMatchObject({ path: { host }, query: { channel: 7 }, signal })
  const sent = (requests[0] as { body: FormData }).body.get('file') as File
  expect(sent.name).toBe(file.name)
  expect(await sent.text()).toBe('hello')
  expect(requests[1]).toEqual({
    path: { host, id: 7 },
    body: { content: '', media_id: id },
    signal,
  })
  expect(requests[2]).toEqual({
    path: { host, id: 11 },
    body: { content: 'reply', media_id: id },
    signal,
  })
})

test('downloads use the carrying message and preserve the session cancellation signal', async () => {
  const account = testAccount('alice')
  const signal = account.lifetime.sessionMark()
  let request: unknown
  account.api.call = (async (_: unknown, args: unknown) => {
    request = args
    return new Response('data')
  }) as typeof account.api.call
  const blob = await sendTo(account, downloadFile(host, 42, signal))
  expect(request).toEqual({ path: { host, id: 42 }, signal })
  expect(await blob.text()).toBe('data')
})

test('previews keep the content type and enforce the actual byte count across chunks', async () => {
  const account = testAccount('alice')
  const signal = account.lifetime.sessionMark()
  account.api.call = (async () =>
    new Response(
      new ReadableStream<Uint8Array>({
        start(c) {
          c.enqueue(Uint8Array.of(0, 1))
          c.enqueue(Uint8Array.of(2, 255))
          c.close()
        },
      }),
      { headers: { 'Content-Type': 'audio/ogg', 'Content-Length': '2' } }
    )) as typeof account.api.call
  const preview = await sendTo(account, downloadFile(host, 42, signal, 4))
  expect(preview.type).toBe('audio/ogg')
  expect(new Uint8Array(await preview.arrayBuffer())).toEqual(Uint8Array.of(0, 1, 2, 255))
  await expect(sendTo(account, downloadFile(host, 42, signal, 3))).rejects.toThrow(
    'Attachment too large to preview'
  )
})

test('remote attachments keep opaque ids and unsafe file names out of the page', () => {
  const account = testAccount('alice')
  const filename = '../folder/hello.txt'
  const render = (options = {}) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <MessageText
          host={host}
          message={msg(42, { media: media({ id: 'private-file-id', filename, ...options }) })}
        />
      </AccountProvider>
    )
  const html = render()
  expect(html).toContain('hello.txt')
  expect(html).not.toContain(filename)
  expect(html).not.toContain('private-file-id')
  expect(render({ spoiler: true })).not.toContain('hello.txt')
  expect(render({ removed: true })).toContain('Attachment unavailable')
  expect(render({ kind: 'p2p' })).toContain('Attachment unavailable')
})
