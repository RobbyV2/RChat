import { expect, test } from 'bun:test'
import { onlineGif } from '../online_gif'

const signed = (u: string) =>
  '/api/v1/gifs/file?' + new URLSearchParams({ u, e: '9999999999', s: 'a'.repeat(64) })
const url = 'https://media.example.org/original.gif?rid=1&ct=g'
const preview = signed('https://media.example.org/thumb.gif')
const answer = { id: '17', url, preview, title: ' Celebrate! ', width: 120, height: 90 }

test('only the public file link goes to the draft, the preview stays with the proxy', () => {
  const parsed = onlineGif(answer)
  expect(parsed && { ...parsed, link: String(parsed.link) }).toEqual({
    id: '17',
    link: url,
    path: preview.slice('/api/v1'.length),
    label: 'Celebrate!',
    width: 120,
    height: 90,
  })
  expect(onlineGif({ ...answer, title: ' ' })?.label).toBe('GIF')
})

test('reject credentials, local endpoints, invalid shapes and unsigned or substituted previews', () => {
  for (const value of [
    'file:///home/ann/cat.gif',
    'blob:https://site.test/uuid',
    'http://localhost/a',
    'https://name:password@images.example.org/file',
    'https://192.168.1.5/music.gif',
    'https://127.1/a',
    'http://[::1]/a',
    'https://intranet/a',
    'https://im.local/b',
    'https://host.internal/a',
    'https://host.home.arpa/a',
    'https://intranet./a',
    'https://site.example.org/api/v1/%67ifs/file?u=ignored',
    'https://site.example.org' + preview,
    url + '\nhttps://another.example.org',
  ]) {
    expect(onlineGif({ ...answer, url: value })).toBeNull()
    expect(onlineGif({ ...answer, preview: signed(value) })).toBeNull()
  }
  for (const path of [url, '/gifs/file?u=x', preview + '&u=another', preview + '#id'])
    expect(onlineGif({ ...answer, preview: path })).toBeNull()
  expect(onlineGif({ ...answer, preview: preview.replace('e=9999999999', 'e=nope') })).toBeNull()
  expect(onlineGif({ ...answer, width: 0 })).toBeNull()
  expect(onlineGif({ ...answer, height: 1_000_000 })).toBeNull()
})

test('private preview credentials cannot become shareable file links', () => {
  for (const tail of [
    '#secret',
    '?api_key=private',
    '?%74oken=private',
    '?X-Amz-Signature=private',
  ]) {
    const temporary = 'https://media.example.org/file.gif' + tail
    expect(onlineGif({ ...answer, url: temporary })).toBeNull()
    expect(String(onlineGif({ ...answer, preview: signed(temporary) })?.link)).toBe(url)
  }
})
