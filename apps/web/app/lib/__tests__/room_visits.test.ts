import { beforeEach, describe, expect, test } from 'bun:test'
import type { RoomChannel, RoomMessage, RoomView } from '../api/gen'
import { ChannelPermBit } from '../types'
import { ViewPass, type ViewingTarget } from '../viewing'
import {
  asVisitMessage,
  createRoomVisits,
  followsText,
  parseFollows,
  parseRoomPath,
  readsHistory,
  sendsHere,
  roomPath,
  roomMessageFragment,
  ROOM_FOLLOWS_MAX,
  withArrival,
  withOlder,
} from '../visit/room_visits'

const message = (id: string, content = id): RoomMessage => ({
  id,
  author: { id: 'ik-ann', name: 'Ann', hook: false },
  content,
  created_at: 5,
  expires_at: null,
  edited_at: null,
  reply_to: null,
})

const channel = (id: string, sensitive = false): RoomChannel => ({
  id,
  name: id,
  kind: 'text',
  topic: '',
  sensitive,
  my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
})

const view = (id: string, name = 'Club'): RoomView => ({
  id,
  name,
  color: null,
  members: 3,
  channels: [channel('c1'), channel('c2', true)],
})

describe('published rooms a profile follows', () => {
  test('follows are read defensively and capped', () => {
    expect(parseFollows(null)).toEqual([])
    expect(parseFollows('not json')).toEqual([])
    expect(parseFollows(JSON.stringify({ v: 2, rooms: [{ id: 'a', name: 'A' }] }))).toEqual([])
    expect(parseFollows(JSON.stringify({ v: 1, rooms: [{ id: '', name: 'A' }] }))).toEqual([])
    const many = Array.from({ length: 30 }, (_, i) => ({ id: `p${i}`, name: `R${i}` }))
    const read = parseFollows(followsText([...many, many[0]]))
    expect(read).toHaveLength(ROOM_FOLLOWS_MAX)
    expect(read[0]).toEqual({ id: 'p0', name: 'R0' })
  })

  test('paths name a publication and a channel', () => {
    expect(parseRoomPath(roomPath('p 1'))).toEqual({ id: 'p 1', ch: null })
    expect(parseRoomPath(roomPath('p1', 'c/1'))).toEqual({ id: 'p1', ch: 'c/1' })
    expect(parseRoomPath('/room/p1/c1/?x=1#y')).toEqual({ id: 'p1', ch: 'c1' })
    for (const other of ['/', '/s/club/', '/room/', '/room/a/b/c/', '/rooms/a/', '/room/%E0%A4%A/'])
      expect(parseRoomPath(other)).toBeNull()
  })

  test('message fragments stay on the requested, admitted channel only', () => {
    const url = '/room/pub/main/#message-abc_1%2F2'
    const shown = { id: 'pub', ch: 'main' }
    expect(roomMessageFragment(url, 'main', shown)).toBe('#message-abc_1%2F2')
    expect(roomMessageFragment(url, 'main', { ...shown, ch: 'fallback' })).toBe('')
    expect(roomMessageFragment(url, 'main', { ...shown, id: 'other' })).toBe('')
    expect(roomMessageFragment(url, null, shown)).toBe('')
    for (const hash of ['#random', '#message-%', '#message-%00'])
      expect(roomMessageFragment('/room/pub/main/' + hash, 'main', shown)).toBe('')
  })

  test('arrivals and earlier pages merge without doubles', () => {
    const list = [message('a'), message('b')]
    expect(withArrival(list, message('c')).map(m => m.id)).toEqual(['a', 'b', 'c'])
    expect(withArrival(list, message('b', 'edited')).map(m => m.content)).toEqual(['a', 'edited'])
    expect(withOlder(list, [message('z'), message('a')]).map(m => m.id)).toEqual(['z', 'a', 'b'])
  })

  test('a visitor message shows without previews or files', () => {
    const shown = asVisitMessage(message('m1', 'see https://example.com'), 4)
    expect(shown).toMatchObject({
      id: 4,
      content: 'see https://example.com',
      no_previews: true,
      embeds_hidden: true,
      media: null,
      embeds: [],
    })
    expect(shown.author).toMatchObject({ username: 'ik-ann', display_name: 'Ann' })
    expect(readsHistory(channel('c1'))).toBe(true)
    expect(readsHistory({ my_perms: ChannelPermBit.ViewChannels })).toBe(false)
    expect(sendsHere({ my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.SendMessages })).toBe(
      true
    )
    expect(sendsHere(channel('c1'))).toBe(false)
  })
})

describe('the room visits of a profile', () => {
  let followed: string[][] = []
  let allowed = new Set<string>()
  let prompts: string[] = []
  let answer = true

  const visits = () =>
    createRoomVisits({
      send: () => Promise.reject(new Error('nothing is asked here')),
      follow: ids => void followed.push(ids),
      storageKey: () => 'k',
      viewing: {
        canView: (t: ViewingTarget) => (!t.sensitive || allowed.has(t.key) ? pass(t.key) : null),
        requestViewing: async (t: ViewingTarget) => {
          prompts.push(t.name)
          if (answer) allowed.add(t.key)
          return answer ? pass(t.key) : null
        },
      },
      target: (id, c) => ({
        kind: 'channel',
        key: `${id}/${c.id}`,
        name: c.name,
        sensitive: c.sensitive,
      }),
      post: async (_id, _ch, content) => ({
        id: `m-${content}`,
        author: { id: 'guest:0123456789abcdef', name: 'Guest 0123', hook: false, guest: true },
        content,
        created_at: 5,
        expires_at: null,
        edited_at: null,
        reply_to: null,
      }),
    })
  // A pass as the viewing consent gives one.
  const pass = (key: string) => Object.assign(Object.create(ViewPass.prototype), { target: key })

  beforeEach(() => {
    followed = []
    allowed = new Set()
    prompts = []
    answer = true
    globalThis.localStorage?.removeItem('k')
  })

  test('a room that loaded is followed under its name, at most twenty', () => {
    const v = visits()
    v.restore()
    expect(followed.at(-1)).toEqual([])
    v.visit('p1', 'c1')
    expect(v.useRooms.getState().open).toEqual({ id: 'p1', ch: null, want: 'c1' })
    v.seen(view('p1'))
    v.seen(view('p1'))
    expect(v.useRooms.getState().follows).toEqual([{ id: 'p1', name: 'Club' }])
    expect(followed.at(-1)).toEqual(['p1'])
    v.seen(view('p1', 'Readers'))
    expect(v.useRooms.getState().follows).toEqual([{ id: 'p1', name: 'Readers' }])
    for (let i = 2; i < 30; i++) v.seen(view(`p${i}`))
    expect(v.useRooms.getState().follows).toHaveLength(ROOM_FOLLOWS_MAX)
    v.unfollow('p29')
    expect(v.useRooms.getState().follows.some(f => f.id === 'p29')).toBe(false)
  })

  test('a room that stops being readable keeps nothing open', async () => {
    const v = visits()
    v.visit('p1')
    v.room('p1')
    await v.pick(channel('c1'))
    expect(v.useRooms.getState().open?.ch).toBe('c1')
    v.heard({ type: 'room_updated', publication: 'p2' })
    expect(v.useRooms.getState().open?.ch).toBe('c1')
    v.heard({ type: 'room_updated', publication: 'p1' })
    await Promise.resolve()
    await Promise.resolve()
    expect(v.useRooms.getState().open).toEqual({ id: 'p1', ch: null, want: null })
  })

  test('a marked channel opens only after the viewer agrees', async () => {
    const v = visits()
    v.visit('p1')
    await v.pick(channel('c1'))
    expect(v.useRooms.getState().open?.ch).toBe('c1')
    expect(prompts).toEqual([])

    answer = false
    await v.pick(channel('c2', true))
    expect(prompts).toEqual(['c2'])
    expect(v.useRooms.getState().open?.ch).toBeNull()
    expect(v.pass('p1', channel('c2', true))).toBeNull()

    answer = true
    await v.pick(channel('c2', true))
    expect(v.useRooms.getState().open?.ch).toBe('c2')
    expect(v.pass('p1', channel('c2', true))).not.toBeNull()
    await v.pick(null)
    expect(v.useRooms.getState().open).toEqual({ id: 'p1', ch: null, want: null })
    v.leave()
    expect(v.useRooms.getState().open).toBeNull()
  })
  test("a guest's text is posted through the instance and comes back as the bridge posted it", async () => {
    const v = visits()
    const m = await v.post('p1', 'c1', 'hello')
    expect([m.content, m.author.guest, m.author.name]).toEqual(['hello', true, 'Guest 0123'])
  })
})
