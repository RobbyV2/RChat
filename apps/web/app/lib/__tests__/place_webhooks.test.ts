import { expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import { featureAt, isUnsupported } from '../place/feature'
import { webhooks, type HookForm } from '../place/webhooks'
import { serverDetail } from './fixtures'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld, type Seat } from './helpers/place_contract'

const FORM: HookForm = { name: 'Deploys', channel: null, kind: 'identicon', color: '#5c6bc0' }

// A seat of a server or room with one text channel, and the calls its webhooks made.
const seat = (world: ContractWorld, who: Seat, manages: boolean, calls: string[]) => {
  const { place, account } = who
  if (place.kind === 'hostedServer') {
    const detail = {
      ...serverDetail(world.server),
      channels: [{ id: 3, name: 'general', kind: 'text' }],
    }
    account.store.setState({ servers: { [world.server]: detail } } as never)
    let token = 0
    const hook = (id: number, name: string, channel: number) => ({
      id,
      name,
      channel_id: channel,
      avatar_kind: 'identicon',
      avatar_color: null,
      creator: null,
      created_at: 1,
      last_used_at: null,
      kind: 'incoming',
    })
    const list: ReturnType<typeof hook>[] = []
    answerOp(account.api, ops.list_webhooks, async () => list as never)
    answerOp(account.api, ops.create_webhook, async ({ body }) => {
      calls.push(`create ${body.name}`)
      list.push(hook(5, body.name, body.channel_id))
      return { ...list[0], token: `t${++token}`, path: `/api/v1/webhooks/5/t${token}` } as never
    })
    answerOp(account.api, ops.update_webhook, async ({ body }) => {
      calls.push(`update ${body?.name}`)
      if (body?.name) list[0].name = body.name
      return list[0] as never
    })
    answerOp(account.api, ops.reset_token, async () => {
      calls.push('reset')
      return { ...list[0], token: `t${++token}`, path: `/api/v1/webhooks/5/t${token}` } as never
    })
    answerOp(account.api, ops.delete_webhook, async () => {
      calls.push('delete')
      list.length = 0
      return { ok: true }
    })
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      me: 'join',
      perms: 0,
      readOnly: null,
      hooksManaged: manages,
      hooks: [] as { id: string; name: string; ch: string; keeper: string }[],
      channels: [{ id: 'c1', name: 'general', kind: 'text' }],
      members: [],
    }
    const put = () => {
      const state = {
        servers: { [world.room]: { ...view, hooks: [...view.hooks] } as unknown as ServerView },
        me: who.name,
      }
      place.app.useP2p.setState(state as never)
      Object.assign(place.app.useP2p.getInitialState(), state)
    }
    put()
    let token = 0
    const kept: { id: number; ik: string; room: string; hook: string; pending: number }[] = []
    Object.assign(place.app.p2pServer, {
      createHook: async (_room: string, hook: { name: string; ch: string }) => {
        calls.push(`create ${hook.name}`)
        view.hooks.push({ id: 'h1', name: hook.name, ch: hook.ch, keeper: who.name })
        put()
        return 'h1'
      },
      changeHook: async (_room: string, id: string, change: Record<string, unknown>) => {
        if (!manages) return "You can't manage webhooks in this server"
        calls.push(`change ${Object.keys(change).join(',')}`)
        if ('remove' in change) view.hooks = view.hooks.filter(h => h.id !== id)
        else if ('takeOver' in change) view.hooks[0].keeper = who.name
        else view.hooks[0].name = String(change.name)
        put()
        return null
      },
      signHookPost: async () => {
        calls.push('test')
        return 'signed'
      },
    })
    answerOp(account.api, ops.list_hooks, async () => kept as never)
    answerOp(account.api, ops.create_hook, async ({ body }) => {
      calls.push(`url ${body.hook}`)
      if (!kept.length) kept.push({ id: 9, ...body, pending: 2 })
      return { ...kept[0], token: `t${++token}`, path: `/api/v1/p2p/hooks/9/t${token}` } as never
    })
    answerOp(account.api, ops.reset_hook_token, async () => {
      calls.push('reset')
      return { ...kept[0], token: `t${++token}`, path: `/api/v1/p2p/hooks/9/t${token}` } as never
    })
    answerOp(account.api, ops.delete_hook, async () => {
      calls.push('forget')
      kept.length = 0
      return { ok: true }
    })
    return { here: featureAt(webhooks, place), foreign: () => (view.hooks[0].keeper = 'other') }
  }
  return { here: featureAt(webhooks, place), foreign: () => {} }
}

placeContract(webhooks, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no webhooks', () => {
      const { here } = seat(world(), world().ann, true, [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'

  test('reading the facts twice returns the same snapshot', () => {
    const { here } = seat(world(), world().ann, true, [])
    if (isUnsupported(here)) throw new Error(here.line)
    expect(here.facts.get()).toBe(here.facts.get())
    expect(here.facts.get().channels.length).toBeGreaterThan(0)
    expect(here.facts.get().notes.length > 0).toBe(!hosted)
  })

  test('a webhook is made with a URL shown once, renamed, given a new URL and deleted', async () => {
    const calls: string[] = []
    const { here } = seat(world(), world().ann, true, calls)
    if (isUnsupported(here)) throw new Error(here.line)
    const before = here.facts.get().rev
    const channel = here.facts.get().channels[0].key
    expect(await here.list()).toEqual([])
    await here.create({ ...FORM, channel })
    expect(here.facts.get().rev).not.toBe(before)
    const first = here.url.get()
    expect(first?.name).toBe('Deploys')
    expect(
      (hosted ? /\/api\/v1\/webhooks\/5\/t1$/ : /\/api\/v1\/p2p\/hooks\/9\/t1$/).test(
        first?.url ?? ''
      )
    ).toBe(true)
    const [row] = await here.list()
    expect([row.name, row.channel, row.mine, row.follow]).toEqual(['Deploys', channel, true, null])
    expect(row.pending).toBe(hosted ? 0 : 2)
    expect(here.heldUrl(row)).toBe(first!.url)
    here.dismissUrl()
    expect(here.url.get()).toBeNull()
    expect(here.heldUrl(row)).toBe(first!.url)

    await here.update(row, { ...FORM, name: 'Builds', channel })
    expect((await here.list())[0].name).toBe('Builds')
    await here.newUrl(row)
    expect(/t2$/.test(here.url.get()?.url ?? '')).toBe(true)
    expect(here.takeOver === null).toBe(hosted)
    expect(here.test === null).toBe(hosted)
    expect(typeof here.menu).toBe('function')
    await here.test?.(row)
    await here.remove(row)
    expect(await here.list()).toEqual([])
    expect(here.heldUrl(row)).toBeNull()
    expect(calls).toEqual(
      hosted
        ? ['create Deploys', 'update Builds', 'reset', 'delete']
        : [
            'create Deploys',
            'url h1',
            'change name,ch,av',
            'reset',
            'test',
            'change remove',
            'forget',
          ]
    )
  })

  if (!hosted) {
    test('a webhook someone else keeps is taken over with a new URL of your own', async () => {
      const calls: string[] = []
      const { here, foreign } = seat(world(), world().ann, true, calls)
      if (isUnsupported(here)) throw new Error(here.line)
      await here.create({ ...FORM, channel: 'c1' })
      foreign()
      calls.length = 0
      const [row] = await here.list()
      await here.takeOver?.(row)
      expect(calls).toEqual(['change takeOver', 'url h1'])
      expect(/t2$/.test(here.url.get()?.url ?? '')).toBe(true)
    })

    test('a member who does not manage webhooks reads the list and may not change it', async () => {
      const { here } = seat(world(), world().bob, false, [])
      if (isUnsupported(here)) throw new Error(here.line)
      expect(here.facts.get().editable).toBe(false)
      expect(await here.list()).toEqual([])
      let refused: unknown = null
      await here
        .update(
          {
            key: 'h1',
            name: 'x',
            owner: null,
            channel: 'c1',
            avatar: { kind: 'identicon', color: null },
            seed: '',
            lastUsed: undefined,
            by: null,
            follow: null,
            mine: false,
            pending: 0,
          },
          FORM
        )
        .catch((e: unknown) => (refused = e))
      expect(refused instanceof Error).toBe(true)
    })
  }
})
