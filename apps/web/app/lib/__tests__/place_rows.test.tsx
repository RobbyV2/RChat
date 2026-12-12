import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ListedRow } from '../../components/listed_row'
import { registerAppActions } from '../actions/index'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { RULES_VERSION } from '../p2p/acl/rules'
import type { P2pMessage } from '../p2p/dm'
import type { ComposerList } from '../place/composer'
import { featureAt, isUnsupported } from '../place/feature'
import { P2pDm, P2pRoom } from '../place/place'
import { PlaceProvider } from '../place/react'
import { rowActs } from '../place/row_acts'
import { peerFlags, rows } from '../place/rows'
import { CAN_ALL } from '../channel_perms'
import { shownOf } from '../place/shown'
import type { RChatState } from '../store_types'
import type { Message } from '../types'
import type { View } from '../view'
import { msg, user } from './fixtures'
import { NO_HANDLERS } from './helpers/peer_row'
import { placeContract, type ContractWorld } from './helpers/place_contract'

beforeAll(registerAppActions)

const said = (id: string, sender: string, over: Partial<P2pMessage> = {}) =>
  ({
    id,
    sender,
    ts: 5_000,
    sentTs: 5_000,
    body: 'who brings the map',
    att: [],
    reactions: [],
    mentions: [],
    edited: null,
    ...over,
  }) as P2pMessage

// Ann's side as a member who may write, with her own message and one of Bob's that mentions her
// in the conversation, and a thread open on Bob's with one reply of hers. With `answers`, Bob's
// answers a message of hers instead of naming her, with its ping or without. Gives the rows of
// `list` and the two messages as the list shows them.
const seat = (
  world: ContractWorld,
  list: ComposerList,
  pinned = false,
  answers?: 'ping' | 'quiet'
) => {
  const { place, account } = world.ann
  let own: Message
  let theirs: Message
  if (place.kind === 'hostedServer' || place.kind === 'hostedDm') {
    const inServer = place.kind === 'hostedServer'
    const view: View = inServer
      ? { kind: 'channel', server: world.server, channelId: 1 }
      : { kind: 'dm', dmId: world.dmId }
    const at = { channel_id: inServer ? 1 : null, dm_id: inServer ? null : world.dmId }
    theirs = msg(5, {
      author: user('bob'),
      content: answers ? 'who brings the map' : '@ann who brings the map',
      pinned_at: pinned ? 5 : null,
      ...(answers
        ? {
            reply_to: {
              id: 4,
              author: user('ann'),
              content: 'I bring the tent',
              deleted: false,
              forward: null,
              has_media: false,
              mention: answers === 'ping',
            },
          }
        : {}),
      ...at,
    })
    own = msg(list === 'main' ? 6 : 7, { author: user('ann'), ...at })
    const state = {
      view,
      guest: false,
      me: { ...user('ann'), servers: [{ name: world.server }] },
      servers: {
        [world.server]: {
          channels: [{ id: 1, name: 'deck', my_perms: 2n ** 40n - 1n }],
          roles: [],
        },
      },
      panel: { kind: 'thread', root: theirs },
    } as unknown as Partial<RChatState>
    account.store.setState(state)
    Object.assign(account.store.getInitialState(), account.store.getState())
  } else {
    const ch = place.kind === 'p2pRoom' ? 'c1' : null
    const head = said('e5', 'B', {
      mentions: answers ? [] : ['A'],
      replies: 1,
      pinned: pinned ? 5 : null,
      ...(answers
        ? {
            reply: {
              id: 'e4',
              sender: 'A',
              body: 'I bring the tent',
              ...(answers === 'quiet' ? { quiet: true as const } : {}),
            },
          }
        : {}),
    })
    const mine = said(list === 'main' ? 'e6' : 'e7', 'A')
    const state = {
      me: 'A',
      reader: false,
      elsewhere: false,
      status: 'ready',
      movedAt: null,
      movingAt: null,
      contacts: [{ ik: 'B', name: 'Bob', state: 'mutual' }],
      rooms: { [world.room]: { peer: 'B', full: false } },
      chat: {
        room: world.room,
        ch,
        peer: place.kind === 'p2pDm' ? 'B' : '',
        messages: [head, said('e6', 'A')],
        more: false,
        loading: false,
        readSeq: 0,
        missed: [],
      },
      thread: {
        room: world.room,
        ch,
        root: 'e5',
        head,
        messages: [said('e7', 'A')],
        more: false,
        loading: false,
      },
      ...(place.kind === 'p2pRoom'
        ? {
            servers: {
              [world.room]: {
                id: world.room,
                rules: RULES_VERSION,
                perms: 0,
                me: 'join',
                members: [
                  { ik: 'A', name: 'Ann', m: 'join' },
                  { ik: 'B', name: 'Bob', m: 'join' },
                ],
                memberList: { hide: false, roles: null, channels: [] },
                colors: { banner: null, name: null },
                features: {},
                join: { mode: 'invite', listed: false, pw: null },
                pause: null,
                fileKeep: 0,
                hooks: [],
                hooksManaged: false,
                channels: [{ id: 'c1', name: 'deck', kind: 'text', perms: 2n ** 31n - 1n }],
                owners: [],
                owner: null,
              },
            },
          }
        : {}),
    }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), place.app.useP2p.getState())
    const here =
      place.kind === 'p2pRoom'
        ? P2pRoom.open(place.app, world.room, list)
        : P2pDm.open(place.app, world.room, list)
    const shown = shownOf(here).get()
    const row = (id: string) => {
      const found = shown.rows.find(r => r.p.id === id)
      if (!found) throw new Error(`no row ${id}`)
      return found.m
    }
    theirs = row('e5')
    own = row(mine.id)
  }
  const here = featureAt(rows, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return { rows: here.at(list), own, theirs }
}

test('local lines never become posts or offer public activity', () => {
  const where = {
    me: 'A',
    room: true,
    thread: false,
    acts: true,
    held: CAN_ALL,
    features: {
      react: true,
      pin: true,
      edit: true,
      thread: true,
      reply: true,
      forward: true,
      poll: true,
    },
  }
  const notice = said('event', 'A', { system: { kind: 'join', ik: 'A' } })
  const flags = (p: P2pMessage) => peerFlags(p, where, { timedOut: false })
  expect(flags(notice)).toMatchObject({
    canReact: true,
    canUnreact: true,
    canEdit: false,
    canPin: false,
    canDelete: false,
    canForward: false,
    canReply: false,
    thread: null,
  })
  for (const line of [
    said('call:here', 'B', { call: { id: 'here', video: false, outcome: 'missed', local: true } }),
    said('event:welcome', 'A', { system: { kind: 'automation', ik: 'A' } }),
    { ...notice, archived: true },
    { ...notice, removed: true },
    { ...notice, unreadable: true },
  ])
    expect(flags(line)).toMatchObject({ canReact: false, canUnreact: false })
  expect(peerFlags(notice, where, { timedOut: true }).canReact).toBe(false)
  expect(
    peerFlags(notice, { ...where, held: { ...CAN_ALL, react: false } }, { timedOut: false })
  ).toMatchObject({ canReact: false, canUnreact: true })
})

placeContract(rows, (kind, world) => {
  const hosted = kind === 'hostedServer' || kind === 'hostedDm'
  const free = { timedOut: false }

  test('the line keeps its text, reactions and one add control, without the post toolbar', () => {
    const { rows, own } = seat(world(), 'main')
    const { account, app, place } = world().ann
    const render = (kind: string, reacts: boolean, canReact: boolean) => {
      const m = {
        ...own,
        kind,
        content: 'on',
        reactions: reacts ? [{ emoji: '🎉', count: 1, me: false, first_at: 2 }] : [],
      }
      return renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PlaceProvider place={place}>
              <ListedRow
                m={m}
                first
                last
                divider={false}
                flash={false}
                editing={false}
                {...rows.get().of(m, free)}
                canReact={canReact}
                on={NO_HANDLERS}
              />
            </PlaceProvider>
          </P2pProvider>
        </AccountProvider>
      )
    }
    const lines =
      kind === 'hostedServer' || kind === 'p2pRoom'
        ? ['join', 'leave', 'pin', 'storage']
        : ['pin', 'storage']
    for (const line of lines) {
      const full = render(line, true, true)
      expect(full).toContain(`data-system="${line}"`)
      expect(full).toContain('data-reaction="🎉"')
      expect(full).not.toContain('data-toolbar')
      expect(full.match(/data-add-reaction=/g)).toHaveLength(1)
      expect(render(line, false, true).match(/data-add-reaction=/g)).toHaveLength(1)
      const read = render(line, true, false)
      expect(read).toContain('data-reaction="🎉"')
      expect(read).not.toContain('data-add-reaction')
    }
  })

  test('your own row can be edited and deleted, someone else’s answered and reacted to', () => {
    const { rows, own, theirs } = seat(world(), 'main')
    const state = rows.get()
    expect(rows.get()).toBe(state)
    expect(state.acts).toBe(true)
    expect(state.until).toBeNull()
    expect(state.of(own, free)).toMatchObject({
      canEdit: true,
      canDelete: true,
      canReact: true,
      mentioned: false,
      server: kind === 'hostedServer' ? world().server : null,
    })
    expect(state.of(theirs, free)).toMatchObject({
      canEdit: false,
      canReply: true,
      canReact: true,
      mentioned: true,
    })
    expect(state.of(own, free).local === true).toBe(!hosted)
    expect(state.of(own, free).sent).toBe(hosted ? undefined : 'delivered')
  })

  test('an answer marks the row of the person it answers only with its ping', () => {
    const marked = (answers: 'ping' | 'quiet') => {
      const { rows, theirs } = seat(world(), 'main', false, answers)
      return rows.get().of(theirs, free).mentioned
    }
    expect([marked('ping'), marked('quiet')]).toEqual([true, false])
  })

  test('turning off replies and forwarding hides those message actions independently', () => {
    const room = seat(world(), 'main')
    const account = world().ann.account.store
    const settings = account.getState().settings
    for (const [replies, forwarding] of [
      [false, true],
      [true, false],
      [false, false],
    ]) {
      account.setState({ settings: { ...settings, replies, forwarding } })
      const row = room.rows.get().of(room.theirs, free)
      expect([row.canReply, row.canForward]).toEqual([replies, forwarding])
      expect(row.thread).not.toBeNull()
    }
  })

  test('reactions and pins can be removed after their switches are turned off', () => {
    const account = world().ann.account.store
    const settings = account.getState().settings
    account.setState({ settings: { ...settings, reactions: false, pins: false } })
    for (const pinned of [false, true]) {
      const { rows, theirs } = seat(world(), 'main', pinned)
      expect(rows.get().of(theirs, free)).toMatchObject({
        canReact: false,
        canUnreact: true,
        canPin: pinned,
      })
      expect(rows.get().pins).toBe(true)
    }
  })

  test('a row of the conversation can start a thread, a row of a thread cannot', () => {
    const main = seat(world(), 'main')
    expect(main.rows.get().of(main.theirs, free).thread).not.toBeNull()
    expect(main.rows.get().of(main.theirs, free).chip).toBe(true)
    const thread = seat(world(), 'thread')
    const flags = thread.rows.get()
    expect(flags.of(thread.own, free).thread).toBeNull()
    expect(flags.of(thread.own, free).canDelete).toBe(true)
    expect(flags.of(thread.theirs, { timedOut: false, root: true }).canDelete).toBe(false)
  })

  test('the conversation takes pins from who may pin there, a thread from nobody', () => {
    const main = seat(world(), 'main')
    expect(main.rows.get().pins).toBe(true)
    expect(main.rows.get().of(main.theirs, free).canPin).toBe(true)
    if (kind === 'hostedServer' || kind === 'p2pRoom')
      expect(main.rows.get().of(main.theirs, { timedOut: true }).canPin).toBe(false)
    const thread = seat(world(), 'thread')
    expect(thread.rows.get().pins).toBe(false)
    expect(thread.rows.get().of(thread.own, free).canPin).toBe(false)
  })

  test('a timeout leaves your own row its delete and nothing else', () => {
    const { rows, own, theirs } = seat(world(), 'main')
    const timed = { timedOut: true }
    const flags = rows.get().of(own, timed)
    if (kind === 'hostedServer' || kind === 'p2pRoom') {
      expect(flags).toMatchObject({ canEdit: false, canReact: false, canDelete: true })
      expect(rows.get().of(theirs, timed).canReply).toBe(false)
    } else expect(rows.get().until).toBeNull()
  })

  test('one row draws the flags of either side', () => {
    const { rows, own } = seat(world(), 'main')
    const { account, app, place } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PlaceProvider place={place}>
            <ListedRow
              m={own}
              first
              last
              divider={false}
              flash={false}
              editing={false}
              {...rows.get().of(own, free)}
              on={NO_HANDLERS}
            />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('aria-label="Edit"')
    expect(html).toContain('aria-label="Reply"')
  })
})

placeContract(rowActs, (kind, world) => {
  const hosted = kind === 'hostedServer' || kind === 'hostedDm'
  const acts = (list: ComposerList) => {
    const here = featureAt(rowActs, world().ann.place)
    if (isUnsupported(here)) throw new Error(here.line)
    return here.at(list)
  }

  test('a row asked to be edited gets its box in its own list, and the box writes the edit', () => {
    const { own } = seat(world(), 'main')
    const main = acts('main')
    expect(main.editing.get()).toBeNull()
    main.edit(own)
    const edit = main.editing.get()
    expect(edit?.key).toBe(hosted ? String(own.id) : 'e6')
    expect(main.editing.get()).toBe(edit)
    expect(acts('thread').editing.get()).toBeNull()
    edit?.binding.setText('who brings the chart')
    expect(main.editing.get()?.binding.text).toBe('who brings the chart')
    expect(main.editing.get()?.binding.getText()).toBe('who brings the chart')
    main.editing.get()?.binding.cancel(false)
    expect(main.editing.get()).toBeNull()
  })

  test('the menu of a row is headed by quick reactions where the reader may react', () => {
    const { theirs } = seat(world(), 'main')
    acts('main').menu(theirs, 1, 2, 'quick')
    const opened = world().ann.account.store.getState().contextMenu
    expect([(opened?.items.length ?? 0) > 0, opened?.header]).toEqual([true, 'quick'])
  })

  test('a press runs what the menu of the row offers, and nothing the menu leaves out', () => {
    const { theirs } = seat(world(), 'main')
    const { account, app } = world().ann
    const marked: (string | number)[] = []
    if (hosted)
      account.store.setState({
        markUnread: async (_list: string, m: Message) => void marked.push(m.id),
      } as never)
    else if (app) app.p2pDm.markUnread = async (id: string) => void marked.push(id)
    acts('main').press(theirs, 'unread', 0, 0)
    expect(marked).toEqual([hosted ? theirs.id : 'e5'])
    // A reply in a hosted thread is not where a conversation's unread mark starts.
    if (!hosted) return
    acts('thread').press(seat(world(), 'thread').own, 'unread', 0, 0)
    expect(marked.length).toBe(1)
  })
})
