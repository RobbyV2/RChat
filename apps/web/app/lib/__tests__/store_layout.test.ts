import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { dmView, folderLabel, railOrder, railServers, useStore } from '../store'
import { emptyLayout, type Folder, type Layout } from '../nav_layout'
import { home } from './home_instance'
import type { DmSummary, ServerSummary, WsEvent } from '../types'
import { accountBackground, me, memoryStorage, msg, serverDetail, until, user } from './fixtures'
import { Secret } from '../secret'
import { plain } from './helpers/secret'
import { writeJson } from '../api/masks'

const grants = () =>
  Object.fromEntries(
    Object.entries(useStore.getState().guestGrants).map(([server, grant]) => [server, plain(grant)])
  )

const st = () => useStore.getState()
const dispatch = (ev: WsEvent) => st().applyWsEvent(ev)
const dm = (id: number, other: string, is_self = false): DmSummary => ({
  id,
  other: user(other),
  is_self,
  closed: false,
  friend: false,
  last_message_at: null,
  last_message_id: null,
  seal: { forced: false, on: false },
})
const srv = (name: string): ServerSummary => ({
  name,
  display_name: name,
  creator: null,
  is_admin: false,
  banner_color: null,
  icon_image: null,
  icon_kind: 'identicon' as const,
  name_color: null,
  profiles_mode: 'all' as const,
  timed_out_remaining: null,
  timed_out_until: null,
})
const recent = () => dmView(st()).recent.map(d => d.id)
const pinned = () => dmView(st()).pinned.map(d => d.id)

const storage = new Map<string, string>()
const saved = (key: string): Layout | null => {
  const raw = storage.get(key)
  return raw ? (JSON.parse(raw) as Layout) : null
}

const realFetch = globalThis.fetch
const serve = (body: unknown) => {
  globalThis.fetch = (async (input: string | URL | Request) =>
    new Response(writeJson(accountBackground(input) ?? body), {
      status: 200,
    })) as unknown as typeof fetch
}

beforeEach(() => {
  storage.clear()
  Object.assign(globalThis, {
    localStorage: {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => void storage.set(k, v),
      removeItem: (k: string) => void storage.delete(k),
    },
  })
  useStore.setState({
    me: me('alice', { servers: [srv('rchat'), srv('a'), srv('b')] }),
    guest: false,
    guestServers: ['rchat'],
    view: null,
    servers: {},
    reads: {},
    dms: [dm(1, 'alice', true), dm(2, 'bob'), dm(3, 'carol')],
    dmsMore: false,
    layout: emptyLayout,
  })
})

afterEach(() => {
  globalThis.fetch = realFetch
  Object.assign(globalThis, { localStorage: memoryStorage })
})

describe('rail order', () => {
  test('moving a server reorders the rail and persists per account', () => {
    st().moveServer('b', 0)
    expect(railOrder(st())).toEqual(['b', 'rchat', 'a'])
    expect(saved('rchat_layout:alice')?.servers).toEqual(['b', 'rchat', 'a'])
  })

  test('joined servers append, renames keep the slot, leaving drops it', () => {
    st().moveServer('rchat', 2)
    useStore.setState({
      me: me('alice', { servers: [srv('rchat'), srv('a'), srv('b'), srv('c')] }),
    })
    expect(railOrder(st())).toEqual(['a', 'b', 'rchat', 'c'])
    dispatch({
      type: 'server_renamed',
      old_name: 'b',
      server: {
        name: 'bee',
        display_name: 'Bee',
        creator: null,
        has_password: false,
        banner_color: null,
        description: null,
        icon_image: null,
        name_color: null,
        public_read: null,
        seal: { forced: false, on: false },
      },
    })
    expect(railOrder(st())).toEqual(['a', 'bee', 'rchat', 'c'])
    expect(saved('rchat_layout:alice')?.servers).toEqual(['a', 'bee', 'rchat'])
    dispatch({ type: 'member_left', server: 'a', username: 'alice' })
    expect(st().layout.servers).toEqual(['bee', 'rchat'])
    expect(saved('rchat_layout:alice')?.servers).toEqual(['bee', 'rchat'])
  })

  test('guests reorder their local server list under the guest key', () => {
    useStore.setState({ me: null, guest: true, guestServers: ['rchat', 'x', 'y'] })
    st().moveServer('y', 0)
    expect(railOrder(st())).toEqual(['y', 'rchat', 'x'])
    expect(saved('rchat_layout:guest')?.servers).toEqual(['y', 'rchat', 'x'])
    expect(st().guestServers).toEqual(['rchat', 'x', 'y'])
  })

  test('reloadLayout picks up a change made in another tab', () => {
    storage.set('rchat_layout:alice', JSON.stringify({ ...emptyLayout, servers: ['a'] }))
    st().reloadLayout()
    expect(railOrder(st())).toEqual(['a', 'rchat', 'b'])
  })
})

describe('server folders', () => {
  const folder = () => st().layout.servers.find((e): e is Folder => typeof e !== 'string')
  const withServers = (...names: string[]) =>
    useStore.setState({ me: me('alice', { servers: names.map(srv) }) })

  test('merging creates a collapsed folder that persists as layout v2', () => {
    withServers('rchat', 'a', 'b', 'c')
    st().mergeServers('c', 'a')
    const f = folder() as Folder
    expect(f).toEqual({ id: f.id, name: null, servers: ['a', 'c'], open: false })
    expect(/^[0-9a-z]+$/.test(f.id)).toBe(true)
    expect(railOrder(st())).toEqual(['rchat', 'a', 'c', 'b'])
    expect(saved('rchat_layout:alice')).toEqual({
      ...emptyLayout,
      v: 2,
      servers: ['rchat', f, 'b'],
    })
  })

  test('adding, moving inside, toggling, renaming and ungrouping go through the store', () => {
    withServers('rchat', 'a', 'b', 'c')
    st().mergeServers('b', 'a')
    const id = folder()?.id ?? ''
    st().addToFolder('rchat', id)
    expect(folder()?.servers).toEqual(['a', 'b', 'rchat'])
    st().moveIntoFolder('rchat', id, 0)
    expect(folder()?.servers).toEqual(['rchat', 'a', 'b'])
    st().toggleFolder(id)
    st().renameFolder(id, 'Mine')
    expect(folder()).toEqual({ id, name: 'Mine', servers: ['rchat', 'a', 'b'], open: true })
    expect(saved('rchat_layout:alice')?.servers[0]).toEqual(folder())
    st().moveFolder(id, 1)
    expect(st().layout.servers).toEqual(['c', folder() as Folder])
    st().ungroupFolder(id)
    expect(st().layout.servers).toEqual(['c', 'rchat', 'a', 'b'])
  })

  test('a folder color is saved per account and survives a reload', () => {
    withServers('rchat', 'a', 'b', 'c')
    st().mergeServers('b', 'a')
    const id = folder()?.id ?? ''
    st().setFolderColor(id, '#3B82D9')
    expect(folder()).toEqual({ id, name: null, servers: ['a', 'b'], open: false, color: '#3b82d9' })
    expect(saved('rchat_layout:alice')?.servers[1]).toEqual(folder())
    expect(saved('rchat_layout:alice')?.v).toBe(2)
    useStore.setState({ layout: emptyLayout })
    st().reloadLayout()
    expect(folder()?.color).toBe('#3b82d9')
    st().renameFolder(id, 'Work')
    st().toggleFolder(id)
    expect(folder()).toEqual({
      id,
      name: 'Work',
      servers: ['a', 'b'],
      open: true,
      color: '#3b82d9',
    })
    st().setFolderColor(id, null)
    expect(folder()).toEqual({ id, name: 'Work', servers: ['a', 'b'], open: true })
    expect(JSON.stringify(saved('rchat_layout:alice'))).not.toContain('color')
  })

  test('another account on the same browser keeps its own folder colors', () => {
    withServers('rchat', 'a', 'b')
    st().mergeServers('b', 'a')
    st().setFolderColor(folder()?.id ?? '', '#d9483b')
    expect(storage.has('rchat_layout:bob')).toBe(false)
    useStore.setState({ me: me('bob', { servers: [srv('rchat'), srv('a'), srv('b')] }) })
    st().reloadLayout()
    expect(folder()).toBeUndefined()
  })

  test('dragging a server out of a folder of two dissolves it in place', () => {
    withServers('rchat', 'a', 'b', 'c')
    st().mergeServers('b', 'a')
    st().moveServer('a', 3)
    expect(st().layout.servers).toEqual(['rchat', 'b', 'c', 'a'])
  })

  test('server events rename and remove folder children', () => {
    withServers('rchat', 'a', 'b', 'c', 'd')
    st().mergeServers('b', 'a')
    st().addToFolder('c', folder()?.id ?? '')
    dispatch({
      type: 'server_renamed',
      old_name: 'b',
      server: {
        name: 'bee',
        display_name: 'Bee',
        creator: null,
        has_password: false,
        banner_color: null,
        description: null,
        icon_image: null,
        name_color: null,
        public_read: null,
        seal: { forced: false, on: false },
      },
    })
    expect(folder()?.servers).toEqual(['a', 'bee', 'c'])
    expect(saved('rchat_layout:alice')?.servers[1]).toEqual(folder())
    dispatch({ type: 'member_left', server: 'a', username: 'alice' })
    expect(folder()?.servers).toEqual(['bee', 'c'])
    dispatch({ type: 'server_deleted', name: 'c' })
    expect(folder()).toBeUndefined()
    expect(st().layout.servers).toEqual(['rchat', 'bee', 'd'])
    expect(saved('rchat_layout:alice')?.servers).toEqual(['rchat', 'bee', 'd'])
  })

  test('a kicked or banned server leaves its folder', () => {
    withServers('rchat', 'a', 'b')
    st().mergeServers('b', 'a')
    dispatch({ type: 'member_kicked', server: 'b', username: 'alice', banned: true })
    expect(st().layout.servers).toEqual(['rchat', 'a'])
  })

  test('a v1 layout saved by an older version is migrated on load', () => {
    storage.set('rchat_layout:alice', JSON.stringify({ v: 1, servers: ['b', 'a'], dmOrder: [] }))
    st().reloadLayout()
    expect(st().layout).toEqual({ ...emptyLayout, servers: ['b', 'a'] })
    expect(railOrder(st())).toEqual(['b', 'a', 'rchat'])
  })

  test('the tooltip and rename placeholder list only the loaded servers of a folder', () => {
    useStore.setState({
      me: me('alice', {
        servers: [srv('rchat'), { ...srv('a'), display_name: 'Alpha' }, srv('b')],
      }),
    })
    const f: Folder = { id: 'f', name: null, servers: ['a', 'later', 'b'], open: false }
    expect(folderLabel(st(), f)).toBe('Alpha, b')
    expect(folderLabel(st(), { ...f, name: 'Games' })).toBe('Games')
    expect(folderLabel(st(), { ...f, name: 'Games' }, null)).toBe('Alpha, b')
    useStore.setState({
      me: null,
      guest: true,
      guestServers: ['rchat', 'a', 'b'],
      servers: { a: serverDetail('a', { display_name: 'Alpha', creator: 'bob' }) },
    })
    expect(railServers(st())).toEqual([
      { name: 'rchat', display_name: 'rchat', creator: null },
      { name: 'a', display_name: 'Alpha', creator: 'bob' },
      { name: 'b', display_name: 'b', creator: null },
    ])
    expect(folderLabel(st(), f, null)).toBe('Alpha, b')
  })

  test('a cold signed-in account has no guest memberships or folder labels', () => {
    useStore.setState({ me: null, guest: false, guestServers: ['rchat', 'guest-only'] })
    expect(railServers(st())).toEqual([])
    expect(railOrder(st())).toEqual([])
  })

  test('guests keep folders under the guest key', () => {
    useStore.setState({ me: null, guest: true, guestServers: ['rchat', 'x', 'y'] })
    st().mergeServers('y', 'rchat')
    expect(railOrder(st())).toEqual(['rchat', 'y', 'x'])
    expect(saved('rchat_layout:guest')?.servers[0]).toEqual(folder())
    expect(st().guestServers).toEqual(['rchat', 'x', 'y'])
  })
})

describe('dm order', () => {
  test('before any reorder activity moves dms below an unpinned self dm', () => {
    useStore.setState({ layout: { ...emptyLayout, selfPin: 'unpinned' } })
    dispatch({
      type: 'message',
      server: null,
      channel_id: null,
      dm_id: 3,
      dm_users: ['alice', 'carol'],
      message: msg(50, { channel_id: null, dm_id: 3, author: user('carol') }),
    })
    expect(recent()).toEqual([1, 3, 2])
  })

  test('after a manual reorder activity does not move dms but a new dm goes on top', async () => {
    st().setDmList({ sort: 'custom' })
    st().placeDm(1, 'recent', 2)
    expect(recent()).toEqual([2, 3, 1])
    expect(saved('rchat_layout:alice')).toEqual({
      ...emptyLayout,
      dmOrder: [2, 3, 1],
      dmSeen: 3,
      selfPin: 'unpinned',
      dmList: { sort: 'custom', friends: false, unread: false, unreadTop: false },
    })
    dispatch({
      type: 'message',
      server: null,
      channel_id: null,
      dm_id: 3,
      dm_users: ['alice', 'carol'],
      message: msg(50, { channel_id: null, dm_id: 3, author: user('carol') }),
    })
    expect(recent()).toEqual([2, 3, 1])
    serve([dm(9, 'dave')])
    dispatch({ type: 'dm_created', dm_id: 9, dm_users: ['alice', 'dave'] })
    await until(() => recent()[0] === 9)
    expect(recent()).toEqual([9, 2, 3, 1])
  })

  test('pinning by drag or menu moves dms out of recent and back', () => {
    st().placeDm(3, 'pinned', 0)
    st().pinDm(1)
    expect(pinned()).toEqual([3, 1])
    expect(recent()).toEqual([2])
    expect(saved('rchat_layout:alice')?.dmPinned).toEqual([3, 1])
    st().placeDm(1, 'pinned', 0)
    expect(pinned()).toEqual([1, 3])
    st().unpinDm(3)
    expect(pinned()).toEqual([1])
    expect(recent()).toEqual([2, 3])
    st().placeDm(1, 'recent', 0)
    expect(pinned()).toEqual([])
    expect(recent()).toEqual([1, 2, 3])
  })
})

describe('self dm pin', () => {
  const g = globalThis as { window?: unknown; document?: unknown }
  const real = { window: g.window, document: g.document }
  beforeEach(() => {
    g.window = {
      location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
      history: { state: null, pushState: () => {}, replaceState: () => {} },
    }
    g.document = { cookie: '' }
  })
  afterEach(() => {
    home.ws.stop()
    g.window = real.window
    g.document = real.document
    useStore.setState({ token: null })
  })
  const auth = (dms: DmSummary[]) =>
    serve({ token: 'tok', user: me('alice', { servers: [srv('rchat')], dms }) })

  test('signing in pins the self dm on top of saved pins and persists it', async () => {
    storage.set('rchat_layout:alice', JSON.stringify({ ...emptyLayout, dmPinned: [3] }))
    useStore.setState({ me: null, dms: [] })
    auth([dm(1, 'alice', true), dm(2, 'bob'), dm(3, 'carol')])
    await st().login({ username: 'alice', password: 'x' } as never)
    expect(pinned()).toEqual([1, 3])
    expect(recent()).toEqual([2])
    expect(saved('rchat_layout:alice')?.dmPinned).toEqual([1, 3])
  })

  test('unpinning sticks across a reload and a new sign in', async () => {
    st().reloadLayout()
    useStore.setState({ dms: [...st().dms] })
    st().pinDm(2)
    st().unpinDm(1)
    expect(pinned()).toEqual([2])
    expect(recent()).toEqual([1, 3])
    expect(saved('rchat_layout:alice')?.selfPin).toBe('unpinned')
    st().reloadLayout()
    expect(pinned()).toEqual([2])
    useStore.setState({ me: null, dms: [], layout: emptyLayout })
    auth([dm(1, 'alice', true), dm(2, 'bob'), dm(3, 'carol')])
    await st().login({ username: 'alice', password: 'x' } as never)
    expect(pinned()).toEqual([2])
    expect(recent()).toEqual([1, 3])
  })

  test('dragging it back into pinned turns auto pinning on again', () => {
    st().unpinDm(1)
    st().placeDm(1, 'pinned', 0)
    expect(pinned()).toEqual([1])
    expect(saved('rchat_layout:alice')?.selfPin).toBe('auto')
  })

  test('a self dm created later goes to the top of pinned', async () => {
    useStore.setState({
      dms: [dm(2, 'bob'), dm(3, 'carol')],
      layout: { ...emptyLayout, dmPinned: [3] },
    })
    serve(dm(8, 'alice', true))
    globalThis.fetch = (async (input: string | URL | Request) =>
      new Response(
        writeJson(
          accountBackground(input) ??
            (String(input).includes('/messages') ? [] : dm(8, 'alice', true))
        ),
        {
          status: 200,
        }
      )) as unknown as typeof fetch
    await st().startDm('alice')
    expect(pinned()).toEqual([8, 3])
    expect(recent()).toEqual([2])
  })
})

describe('guest grants', () => {
  const renamed = (old_name: string, name: string): WsEvent => ({
    type: 'server_renamed',
    old_name,
    server: {
      name,
      display_name: name,
      creator: null,
      has_password: true,
      banner_color: null,
      description: null,
      icon_image: null,
      name_color: null,
      public_read: null,
      seal: { forced: false, on: false },
    },
  })

  test('a password change keeps the grant and a rename moves it', () => {
    serve(serverDetail('club'))
    useStore.setState({ me: null, guest: true, guestServers: ['rchat', 'club'] })
    useStore.setState({ guestGrants: { club: Secret.of('g1') } })
    dispatch(renamed('club', 'club'))
    expect(grants()).toEqual({ club: 'g1' })
    expect(storage.get('rchat_guest_grants') ?? null).toBeNull()
    dispatch(renamed('club', 'den'))
    expect(grants()).toEqual({ den: 'g1' })
    expect(JSON.parse(storage.get('rchat_guest_grants') ?? '{}')).toEqual({ den: 'g1' })
    expect(st().guestServers).toEqual(['rchat', 'den'])
  })
})

describe('guest access', () => {
  test('a guest locked out by a password change drops the server with a notice', async () => {
    globalThis.fetch = (async () =>
      new Response(writeJson({ error: 'Password required' }), {
        status: 401,
      })) as unknown as typeof fetch
    useStore.setState({
      me: null,
      guest: true,
      guestServers: ['rchat', 'club'],
      guestGrants: { club: Secret.of('g1') },
      servers: { club: serverDetail('club', { display_name: 'Club' }) },
      notices: [],
    })
    dispatch({
      type: 'server_renamed',
      old_name: 'club',
      server: {
        name: 'club',
        display_name: 'Club',
        creator: null,
        has_password: true,
        banner_color: null,
        description: null,
        icon_image: null,
        name_color: null,
        public_read: null,
        seal: { forced: false, on: false },
      },
    })
    await until(() => !st().guestServers.includes('club'))
    expect(st().guestServers).toEqual(['rchat'])
    expect(st().guestGrants).toEqual({})
    expect(st().servers.club).toBeUndefined()
    expect(st().notices.map(n => `${n.lead} ${n.name}`)).toEqual(['You were removed from Club'])
  })
})
