import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { InviteSection } from '../../components/invite_dialog'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { featureAt, isUnsupported } from '../place/feature'
import { invites } from '../place/invites'
import type { RChatState } from '../store_types'
import { Perm } from '../types'
import { serverDetail, user } from './fixtures'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { testClock } from './helpers/test_clock'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

const flush = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve()
}

const HOUR = 3_600_000
const DAY = 24 * HOUR

const password = (id: number, by: string, kind = 'link') => ({
  id,
  label: `invite ${id}`,
  created_by: by,
  created_at: 1_700_000_000,
  expires_at: Math.floor(Date.now() / 1000) + 3600,
  max_uses: null,
  uses: 0,
  status: 'live',
  kind,
})

// Ann's side of a server or room where she may invite (or not, with `may` false), holding one
// invite of her own and one of Cid's; what the side is asked is recorded.
const seat = (world: ContractWorld, calls: unknown[][], may = true, manage = false) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    account.store.setState({
      servers: {
        [world.server]: {
          ...serverDetail(world.server),
          has_password: true,
          join_mode: 'invite',
          my_perms: may ? Perm.CreateInvites | (manage ? Perm.ManageInvites : 0n) : 0n,
        },
      },
      me: { ...user('ann'), servers: [{ name: world.server, is_admin: false }] },
    } as unknown as Partial<RChatState>)
    Object.assign(account.store.getInitialState(), account.store.getState())
    answerOp(
      account.api,
      ops.list_passwords,
      async () =>
        ({
          protected: true,
          permanent: false,
          closed: false,
          passwords: [password(1, 'ann'), password(2, 'cid'), password(3, 'ann', 'password')],
        }) as never
    )
    answerOp(account.api, ops.create_password, async ({ body }) => {
      calls.push(['create', body])
      return {
        ...password(4, 'ann'),
        password: 'abcdefgh',
        link: { code: 'abcdefgh', path: '/i/abcdefgh/' },
      } as never
    })
    answerOp(account.api, ops.revoke_password, async ({ path }) => {
      calls.push(['revoke', path.id])
      return { ok: true }
    })
    answerOp(account.api, ops.revoke_links_of, async ({ body }) => {
      calls.push(['revokeAll', body.created_by])
      return { ok: true } as never
    })
    answerOp(account.api, ops.pause_invites, async ({ body }) => {
      calls.push(['pause', body.hours ?? null])
      return { until: null }
    })
    answerOp(account.api, ops.resume_invites, async () => {
      calls.push(['resume'])
      return { ok: true }
    })
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: may ? P.Invite | (manage ? P.ManageServer : 0) : 0,
      roles: [],
      members: [
        { ik: 'A', name: 'Ann', m: 'join', roles: [] },
        { ik: 'C', name: 'Cid', m: 'join', roles: [], below: manage },
      ],
    } as unknown as ServerView
    const state = { servers: { [world.room]: view }, me: 'A' }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    const exp = Date.now() + HOUR
    Object.assign(place.app.p2pServer, {
      codes: async () => [
        { hash: 'h1', exp, revoked: false, label: 'mine', by: 'A', text: 'rci1.mine' },
        { hash: 'h2', exp, revoked: false, label: 'theirs', by: 'C', text: null },
      ],
      issueCode: async (_r: string, ttl: number, label: string) => {
        calls.push(['create', ttl, label])
        return 'rci1.new'
      },
      revokeCode: async (_r: string, hash: string) => void calls.push(['revoke', hash]),
      pauseInvites: async (_r: string, hours: number | null) => {
        calls.push(['pause', hours])
        return null
      },
      resumeInvites: async () => {
        calls.push(['resume'])
        return null
      },
    })
  }
  return featureAt(invites, place)
}

placeContract(invites, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no invites', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'
  const open = (calls: unknown[][] = [], may = true) => {
    const here = seat(world(), calls, may)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }

  if (hosted) {
    test('a revived link below the first page keeps its old number in the manager list', async () => {
      const w = world()
      const here = seat(w, [], true, true)
      if (isUnsupported(here)) throw new Error(here.line)
      const before: (number | null)[] = []
      answerOp(w.ann.account.api, ops.list_passwords, ({ query }) => {
        const cursor = query?.before ?? null
        before.push(cursor)
        return {
          protected: true,
          permanent: false,
          closed: false,
          next: cursor === null ? 28 : null,
          passwords: [password(cursor === null ? 28 : 3, 'ann')],
        } as never
      })
      const stop = here.watch()
      await flush()
      await flush()
      expect(before).toEqual([null, 28])
      expect(here.state.get().rows.map(row => row.id)).toEqual(['28', '3'])
      stop()
    })
  }

  test('invite rows stay until the last view closes, including when a read is in flight', async () => {
    const here = open()
    const closeSettings = here.watch()
    const closeDialog = here.watch()
    await flush()
    closeSettings()
    expect(here.state.get().rows).toHaveLength(2)
    closeDialog()
    expect(here.state.get().ready).toBe(false)

    const closeAgain = here.watch()
    closeAgain()
    await flush()
    expect(here.state.get().ready).toBe(false)
  })

  test('guest visits use the hosted guest switches and a guest-only link', async () => {
    const w = world()
    const calls: unknown[][] = []
    const here = seat(w, calls)
    if (isUnsupported(here)) throw new Error(here.line)
    if (w.ann.place.kind === 'hostedServer') {
      const store = w.ann.place.account.store
      store.setState(s => ({
        settings: {
          ...s.settings,
          guests_enabled: true,
          guest_chat_enabled: true,
          guest_voice_enabled: true,
        },
        servers: {
          ...s.servers,
          [w.server]: { ...s.servers[w.server], guest_chat: true, guest_voice: true },
        },
      }))
      expect(here.state.get().guestVisits).toBe('Guests can read, chat and join voice.')
      await here.create({ ms: null, uses: null, guestsOnly: true })
      expect(calls).toEqual([['create', { kind: 'link', guests_only: true }]])
      store.setState(s => ({ settings: { ...s.settings, guests_enabled: false } }))
      expect(here.state.get().guestVisits).toBeNull()
    } else {
      expect(here.state.get().guestVisits).toBeNull()
      expect(await here.create({ ms: null, uses: null, guestsOnly: true })).toEqual({
        error: 'Guest visits need a hosted server.',
      })
      expect(calls).toEqual([])
    }
  })

  test('managers pause and resume invites and a clock expiry updates an open view', async () => {
    const clock = testClock(1_700_000_000_000)
    const w = world()
    const calls: unknown[][] = []
    const here = seat(w, calls, true, true)
    if (isUnsupported(here)) throw new Error(here.line)
    expect(here.state.get().canPause).toBe(true)
    expect(await here.pause(1)).toBeNull()
    if (hosted) expect(here.state.get().paused).toEqual({ until: null })
    expect(await here.resume()).toBeNull()
    if (hosted) expect(here.state.get().paused).toBeNull()
    expect(calls).toEqual([['pause', 1], ['resume']])
    const until = clock.now() + HOUR
    const place = w.ann.place
    if (place.kind === 'hostedServer') {
      const store = place.account.store
      store.setState(s => ({
        servers: {
          ...s.servers,
          [w.server]: { ...s.servers[w.server], joins_paused: { until: until / 1000 } },
        },
      }))
    } else if (place.kind === 'p2pRoom') {
      place.app.useP2p.setState(s => ({
        servers: { ...s.servers, [w.room]: { ...s.servers[w.room], pause: { until } } },
      }))
    }
    expect(here.state.get().paused).toEqual({ until })
    const changes: unknown[] = []
    const stop = here.state.subscribe(() => changes.push(here.state.get().paused))
    try {
      clock.advance(HOUR - 1)
      expect(here.state.get().paused).toEqual({ until })
      clock.advance(1)
      expect(changes).toEqual([null])
      expect(here.state.get().paused).toBeNull()
    } finally {
      stop()
    }
  })

  test('who manages invites sees whose they are and revokes all of one member', async () => {
    const calls: unknown[][] = []
    const here = seat(world(), calls, true, true)
    if (isUnsupported(here)) throw new Error(here.line)
    const stop = here.watch()
    await flush()
    const state = here.state.get()
    expect(state.manage).toBe(true)
    const theirs = state.rows.find(r => !r.mine)
    expect(theirs?.maker).toBe(hosted ? 'cid' : 'C')
    expect(theirs?.makerName).not.toBeNull()
    expect(await here.revokeAll(hosted ? 'cid' : 'C')).toBeNull()
    expect(calls).toEqual(hosted ? [['revokeAll', 'cid']] : [['revoke', 'h2']])
    stop()
  })

  test('who may invite makes an invite that ends, and lists what they may see', async () => {
    const calls: unknown[][] = []
    const here = open(calls)
    expect(here.state.get().ready).toBe(false)
    const stop = here.watch()
    await flush()
    const state = here.state.get()
    expect(state.ready).toBe(true)
    expect(state.blocked).toBeNull()
    expect(state.lifetimes.map(l => l.ms)).toEqual([
      HOUR / 2,
      HOUR,
      6 * HOUR,
      12 * HOUR,
      DAY,
      7 * DAY,
      hosted ? null : 30 * DAY,
    ])
    expect(state.lifetimes[state.defaultLifetime]?.ms).toBe(7 * DAY)
    expect(state.rows.map(r => [r.mine, r.revoke])).toEqual([
      [true, true],
      [false, false],
    ])
    expect(state.ownOnly).toBe(hosted)
    const res = await here.create({ ms: DAY, uses: null, label: 'club' })
    expect(res).toEqual(
      hosted
        ? { made: { kind: 'link', url: `${world().ann.account.shareOrigin}/i/abcdefgh/` } }
        : { made: { kind: 'code', text: 'rci1.new' } }
    )
    expect(calls[0]).toEqual(
      hosted
        ? ['create', { kind: 'link', expires_in: 86_400, label: 'club' }]
        : ['create', DAY, 'club']
    )
    await here.revoke(state.rows[0].id)
    expect(calls.at(-1)).toEqual(hosted ? ['revoke', 1] : ['revoke', 'h1'])
    stop()
  })

  test('without the right to invite, the form says why', () => {
    const here = open([], false)
    expect(here.state.get().blocked).toBe("You can't invite people here.")
  })

  test('one section draws either side', async () => {
    open()
    const { account, app, place } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <InviteSection place={place} name="Harbor" />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('Edit link')
    expect(html).toContain(hosted ? 'Make a link' : 'Make a code')
  })
})
