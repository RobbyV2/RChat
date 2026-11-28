import { expect, test } from 'bun:test'
import { createApi, type ApiClient } from '../api'
import { accountBenefits, guestCanPost, guestHomeLine, postGuest } from '../guest_chat'
import { ChannelPermBit, type Channel, type ServerDetail, type SiteSettings } from '../types'

function guest(origin: string) {
  const api = createApi(origin + '/api')
  const seen: { path: string; session?: string }[] = []
  let releases!: () => void
  let began!: () => void
  const started = new Promise<void>(resolve => {
    began = resolve
  })
  const hold = new Promise<void>(resolve => {
    releases = resolve
  })
  let rejectFirst = false
  // Each post goes to a widget named after the place it stands for.
  api.call = (async (
    _op: unknown,
    args: { path: { id: string }; headers?: Record<string, string> }
  ) => {
    const path = args.path.id
    const secret = args.headers?.['X-Guest-Session']
    seen.push({ path, session: secret })
    const issued = 'session-' + seen.length
    if (seen.length === 1) {
      began()
      await hold
      if (rejectFirst) throw Error('Could not post')
    }
    return { message: { content: path }, session: secret || issued }
  }) as unknown as ApiClient['call']
  return {
    seen,
    started,
    release: () => releases(),
    fail: () => {
      rejectFirst = true
    },
    post: (server: string, path: string) =>
      postGuest({ api }, server, { widget: path }, { content: path }),
  }
}
test('overlapping first sends share an author across composers without persistent storage', async () => {
  const a = guest('https://chat-a.example'),
    b = guest('https://chat-b.example')
  const first = a.post('garden', 'general')
  await a.started
  const second = a.post('garden', 'thread')
  const other = a.post('music', 'chat')
  const remote = b.post('garden', 'chat')
  await b.started
  b.release()
  await Promise.all([other, remote])
  expect(a.seen.map(s => s.path)).toEqual(['general', 'chat'])
  a.release()
  await Promise.all([first, second])
  expect(a.seen.at(-1)).toEqual({ path: 'thread', session: 'session-1' })
  await a.post('garden', 'other-channel')
  expect(a.seen.at(-1)?.session).toBe(a.seen[2].session)
})
test('a waiting composer acquires a session after the first request fails', async () => {
  const a = guest('https://retry.example')
  a.fail()
  const first = a.post('garden', 'first')
  await a.started
  const second = a.post('garden', 'second')
  a.release()
  expect(await first.catch((e: Error) => e.message)).toBe('Could not post')
  await second
  await a.post('garden', 'retry')
  expect(a.seen.map(s => s.session)).toEqual([undefined, undefined, 'session-2'])
})

test('the guest home says what guests can do on this site', () => {
  const site = (chat: boolean, voice: boolean) => ({
    guests_enabled: true,
    guest_chat_enabled: chat,
    guest_voice_enabled: voice,
  })
  expect(guestHomeLine(site(false, false))).toBe(
    "You're browsing as a guest. You can read servers but not post."
  )
  expect(guestHomeLine(site(true, false))).toBe(
    "You're browsing as a guest. You can send messages in servers that allow it."
  )
  expect(guestHomeLine(site(false, true))).toBe(
    "You're browsing as a guest. You can read servers and join voice in servers that allow it."
  )
  expect(guestHomeLine(site(true, true))).toBe(
    "You're browsing as a guest. You can send messages or join voice in servers that allow it."
  )
  expect(accountBenefits(site(false, true))).toBe(
    'send messages, add friends and get notified when someone mentions you.'
  )
  expect(accountBenefits(site(true, false))).toBe(
    'send direct messages, add friends and get notified when someone mentions you.'
  )
})

test('a guest posts where the channel says they hold Send, or by its restrictions when it says nothing', () => {
  const settings = { guests_enabled: true, guest_chat_enabled: true } as SiteSettings
  const detail = (channel: Partial<Channel>, read_only: number[] = []) =>
    ({
      guest_chat: true,
      read_only,
      channels: [{ id: 1, name: 'general', kind: 'text', slowmode_seconds: 0, ...channel }],
    }) as unknown as ServerDetail
  const view = ChannelPermBit.ViewChannels
  const send = ChannelPermBit.SendMessages
  expect(guestCanPost(settings, detail({ my_perms: view + send }), 1)).toBe(true)
  expect(guestCanPost(settings, detail({ my_perms: view }), 1)).toBe(false)
  expect(guestCanPost(settings, detail({ my_perms: view, restrict_send: false }), 1)).toBe(false)
  expect(guestCanPost(settings, detail({ my_perms: view + send, kind: 'voice' }), 1)).toBe(false)
  expect(guestCanPost(settings, detail({}), 1)).toBe(true)
  expect(guestCanPost(settings, detail({ restrict_send: true }), 1)).toBe(false)
  expect(guestCanPost(settings, detail({}, [1]), 1)).toBe(false)
  expect(
    guestCanPost({ ...settings, guest_chat_enabled: false }, detail({ my_perms: view + send }), 1)
  ).toBe(false)
})
