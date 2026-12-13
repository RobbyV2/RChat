import { expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import { featureAt, isUnsupported } from '../place/feature'
import { outgoingWebhooks, type OutForm } from '../place/outgoing_webhooks'
import { serverDetail } from './fixtures'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld, type Seat } from './helpers/place_contract'

const FORM: OutForm = { name: 'Audit', url: 'https://example.com/in', events: ['message.created'] }

// A seat of a server or room, and the calls its outgoing webhooks made.
const seat = (world: ContractWorld, who: Seat, manages: boolean, calls: string[]) => {
  const { place, account } = who
  const delivery = { id: 1, event: 'ping', status: 'delivered', attempts: 1, created_at: 1 }
  if (place.kind === 'hostedServer') {
    account.store.setState({ servers: { [world.server]: serverDetail(world.server) } } as never)
    const hook = (name: string, url: string, events: string[]) => ({
      id: 5,
      name,
      url,
      url_hidden: false,
      events,
      creator: null,
      enabled: true,
      disabled_at: null,
      disabled_reason: null,
      failures: 0,
      created_at: 1,
    })
    const list: ReturnType<typeof hook>[] = []
    answerOp(
      account.api,
      ops.list_outgoing,
      async () => ({ available: true, webhooks: list }) as never
    )
    answerOp(account.api, ops.create_outgoing, async ({ body }) => {
      calls.push(`create ${body.name}`)
      list.push(hook(body.name, body.url, body.events))
      return { ...list[0], secret: 'whsec_1' } as never
    })
    answerOp(account.api, ops.update_outgoing, async ({ body }) => {
      const patch = Object.fromEntries(
        Object.entries(body ?? {}).filter(([, v]) => v !== undefined)
      )
      calls.push(`update ${Object.keys(patch).join(',')}`)
      Object.assign(list[0], patch)
      return list[0] as never
    })
    answerOp(account.api, ops.reset_secret, async () => {
      calls.push('secret')
      return { ...list[0], secret: 'whsec_2' } as never
    })
    answerOp(account.api, ops.delete_outgoing, async () => {
      calls.push('delete')
      list.length = 0
      return { ok: true }
    })
    answerOp(account.api, ops.test_outgoing, async () => {
      calls.push('test')
      return { ok: true } as never
    })
    answerOp(account.api, ops.list_deliveries, async () => [delivery] as never)
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      me: 'join',
      perms: 0,
      readOnly: null,
      hooksManaged: manages,
      hooks: [],
      outHooks: [] as { id: string; name: string; events: string[]; keeper: string }[],
      channels: [],
      members: [],
    }
    const put = () => {
      const state = {
        servers: {
          [world.room]: { ...view, outHooks: [...view.outHooks] } as unknown as ServerView,
        },
        me: who.name,
      }
      place.app.useP2p.setState(state as never)
      Object.assign(place.app.useP2p.getInitialState(), state)
    }
    put()
    const kept: Record<string, unknown>[] = []
    Object.assign(place.app.p2pServer, {
      createOutHook: async (_room: string, hook: { name: string; events: string[] }) => {
        calls.push(`create ${hook.name}`)
        view.outHooks.push({ id: 'o1', name: hook.name, events: hook.events, keeper: who.name })
        put()
        return 'o1'
      },
      changeOutHook: async (_room: string, id: string, change: Record<string, unknown>) => {
        if (!manages) return "You can't manage webhooks in this server"
        calls.push(`change ${Object.keys(change).join(',')}`)
        if ('remove' in change) view.outHooks = view.outHooks.filter(h => h.id !== id)
        else if ('takeOver' in change) view.outHooks[0].keeper = who.name
        else view.outHooks[0].name = String(change.name)
        put()
        return null
      },
    })
    answerOp(
      account.api,
      ops.list_out_hooks,
      async () => ({ available: true, webhooks: kept }) as never
    )
    answerOp(account.api, ops.create_out_hook, async ({ body }) => {
      calls.push(`keep ${body.hook} ${body.url}`)
      kept.length = 0
      kept.push({ id: 9, ...body, enabled: true, disabled_at: null, disabled_reason: null })
      return { ...kept[0], secret: `whsec_${calls.length}` } as never
    })
    answerOp(account.api, ops.update_out_hook, async ({ body }) => {
      const patch = Object.fromEntries(
        Object.entries(body ?? {}).filter(([, v]) => v !== undefined)
      )
      calls.push(`update ${Object.keys(patch).join(',')}`)
      Object.assign(kept[0], patch)
      return kept[0] as never
    })
    answerOp(account.api, ops.reset_out_secret, async () => {
      calls.push('secret')
      return { ...kept[0], secret: 'whsec_2' } as never
    })
    answerOp(account.api, ops.delete_out_hook, async () => {
      calls.push('forget')
      kept.length = 0
      return { ok: true }
    })
    answerOp(account.api, ops.test_out_hook, async () => {
      calls.push('test')
      return { ok: true } as never
    })
    answerOp(account.api, ops.list_out_deliveries, async () => [delivery] as never)
    return {
      here: featureAt(outgoingWebhooks, place),
      foreign: () => {
        view.outHooks[0].keeper = 'other'
        put()
      },
    }
  }
  return { here: featureAt(outgoingWebhooks, place), foreign: () => {} }
}

placeContract(outgoingWebhooks, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no outgoing webhooks', () => {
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
    expect(here.facts.get().max).toBe(10)
    expect(here.facts.get().notes.length > 0).toBe(!hosted)
  })

  test('one is made with its secret shown once, changed, tested, switched and deleted', async () => {
    const calls: string[] = []
    const { here } = seat(world(), world().ann, true, calls)
    if (isUnsupported(here)) throw new Error(here.line)
    expect(await here.list()).toEqual({ available: true, rows: [] })
    const made = await here.create(FORM)
    expect([made.name, made.value.startsWith('whsec_')]).toEqual(['Audit', true])
    const [row] = (await here.list()).rows
    expect([row.name, row.url, row.mine, row.takesOver, row.enabled]).toEqual([
      'Audit',
      FORM.url,
      true,
      hosted,
      true,
    ])
    await here.update(row, { ...FORM, name: 'Log' })
    expect((await here.list()).rows[0].name).toBe('Log')
    await here.test(row)
    expect((await here.deliveries(row.key)).length).toBe(1)
    await here.enable(row, false)
    expect((await here.list()).rows[0].enabled).toBe(false)
    expect((await here.newSecret(row)).value).toBe('whsec_2')
    expect(typeof here.menu).toBe('function')
    await here.remove(row)
    expect((await here.list()).rows).toEqual([])
    expect(calls).toEqual(
      hosted
        ? ['create Audit', 'update name,url,events', 'test', 'update enabled', 'secret', 'delete']
        : [
            'create Audit',
            `keep o1 ${FORM.url}`,
            'change name,events',
            'update events',
            'test',
            'update enabled',
            'secret',
            'change remove',
            'forget',
          ]
    )
  })

  if (!hosted) {
    test('one that someone else keeps shows no URL and is taken over with a URL of your own', async () => {
      const calls: string[] = []
      const { here, foreign } = seat(world(), world().ann, true, calls)
      if (isUnsupported(here)) throw new Error(here.line)
      await here.create(FORM)
      foreign()
      calls.length = 0
      const [row] = (await here.list()).rows
      expect([row.mine, row.takesOver, row.url, row.urlHidden]).toEqual([false, true, '', true])
      let refused: unknown = null
      await here.test(row).catch((e: unknown) => (refused = e))
      expect(refused instanceof Error).toBe(true)
      await here.enable(row, true, 'https://example.com/mine')
      expect(calls).toEqual(['change takeOver', 'keep o1 https://example.com/mine'])
      expect((await here.list()).rows[0].mine).toBe(true)
    })

    test('a member who does not manage webhooks reads the list and may not change it', async () => {
      const { here } = seat(world(), world().bob, false, [])
      if (isUnsupported(here)) throw new Error(here.line)
      expect(here.facts.get().editable).toBe(false)
      let refused: unknown = null
      await here
        .remove({
          key: 'o1',
          name: 'x',
          url: '',
          urlHidden: true,
          events: [],
          creator: null,
          by: null,
          enabled: false,
          disabledAt: null,
          disabledReason: null,
          mine: false,
          takesOver: true,
        })
        .catch((e: unknown) => (refused = e))
      expect(refused instanceof Error).toBe(true)
    })
  }
})
