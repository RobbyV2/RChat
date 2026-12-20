import { expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import type { FrameChange, FrameLink, RoomFrame } from '../p2p/room_frames'
import { featureAt, isUnsupported } from '../place/feature'
import { frames, roomFrameRow, type FrameConfig } from '../place/frames'
import { serverDetail } from './fixtures'
import { P } from '../p2p/state'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld, type Seat } from './helpers/place_contract'

const CONFIG: FrameConfig = {
  channel: '',
  mode: 'public_read',
  enabled: true,
  composer: false,
  origins: ['https://site.example'],
}
const LINK_ID = 'r' + 'a'.repeat(32)
const KEY = 'b'.repeat(64)

// A seat of a server or room with widgets on for the site, and the calls its frames made.
const seat = (
  world: ContractWorld,
  who: Seat,
  o: { manages: boolean; published: boolean },
  calls: string[]
) => {
  const { place, account } = who
  account.store.setState({
    settings: { ...account.store.getState().settings, widgets: true },
    instance: { ...account.store.getState().instance, widgets: true },
  } as never)
  if (place.kind === 'hostedServer') {
    const detail = serverDetail(world.server)
    account.store.setState({ servers: { [world.server]: detail } } as never)
    const list: Record<string, unknown>[] = []
    answerOp(account.api, ops.widget_list, async () => ({ items: list, next: null }) as never)
    Object.assign(account.api, {
      saveWidget: async (_s: string, id: string | null, body: Record<string, unknown>) => {
        calls.push(`${id === null ? 'create' : 'update'} ${body.mode}`)
        const w = { id: id ?? 'a'.repeat(32), read_key: null, ...body }
        list.splice(0, list.length, w)
        return w
      },
    })
    return { here: featureAt(frames, place), channel: '5' }
  }
  if (place.kind !== 'p2pRoom' || !who.app) return { here: featureAt(frames, place), channel: '' }
  const bridge = 'bridge-ik'
  const view = {
    id: world.room,
    me: 'join',
    perms: o.manages ? P.ManageServer : 0,
    readOnly: null,
    channels: [{ id: 'c1', name: 'general', kind: 'text' }],
    members: [],
    bridgesIn: o.published ? [bridge] : [],
    frames: [] as RoomFrame[],
  }
  const put = () => {
    const state = {
      servers: { [world.room]: { ...view, frames: [...view.frames] } as unknown as ServerView },
      bridge: { ik: bridge, full: false },
      me: who.name,
    }
    who.app!.useP2p.setState(state as never)
    Object.assign(who.app!.useP2p.getInitialState(), state)
  }
  put()
  Object.assign(who.app.p2pServer, {
    saveFrame: async (_room: string, id: string | null, change: FrameChange) => {
      if ('remove' in change) {
        calls.push('remove')
        view.frames = view.frames.filter(f => f.id !== id)
      } else {
        calls.push(
          `${id === null ? 'create' : 'update'} ${change.mode}${change.renew ? ' renew' : ''}`
        )
        const was = view.frames.find(f => f.id === id)
        const f: RoomFrame = {
          id: id ?? 'f1',
          ch: change.ch,
          mode: change.mode,
          on: change.on,
          composer: change.composer,
          origins: change.origins,
          rev: (was?.rev ?? 0) + (change.renew ? 1 : 0),
        }
        view.frames = [...view.frames.filter(x => x.id !== f.id), f]
      }
      put()
      return id ?? 'f1'
    },
    frameLinks: async (): Promise<FrameLink[] | null> =>
      view.frames.map(f => ({
        frame: f.id,
        id: LINK_ID,
        ...(f.mode === 'read_link' ? { key: KEY.slice(1) + f.rev } : {}),
      })),
  })
  return { here: featureAt(frames, place), channel: 'c1' }
}

placeContract(frames, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no frames', () => {
      const { here } = seat(world(), world().ann, { manages: true, published: true }, [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'

  test('reading the facts twice returns the same snapshot', () => {
    const { here } = seat(world(), world().ann, { manages: true, published: true }, [])
    if (isUnsupported(here)) throw new Error(here.line)
    const facts = here.facts.get()
    expect(here.facts.get()).toBe(facts)
    expect(facts.off).toBeNull()
    expect(facts.locked).toBeNull()
    expect(facts.max).toBe(hosted ? null : 50)
    expect(facts.modes.includes('members')).toBe(hosted)
  })

  test('a frame is made, changed with a new link and listed with its address', async () => {
    const calls: string[] = []
    const { here, channel } = seat(world(), world().ann, { manages: true, published: true }, calls)
    if (isUnsupported(here)) throw new Error(here.line)
    expect((await here.page(null, new AbortController().signal)).items).toEqual([])
    const made = await here.save(null, { ...CONFIG, channel })
    expect([made.channel, made.mode, made.enabled]).toEqual([channel, 'public_read', true])
    expect(made.url).toContain('/widget/?id=')
    const linked = await here.save(made.key, { ...CONFIG, channel, mode: 'read_link' })
    expect(linked.mode).toBe('read_link')
    if (hosted) {
      expect(here.renew).toBeNull()
      expect(here.remove).toBeNull()
      expect(calls).toEqual(['create public_read', 'update read_link'])
      return
    }
    expect(linked.url).toContain(`#key=${KEY.slice(1)}0`)
    const renewed = await here.renew!(linked)
    expect(renewed.key).toBe(linked.key)
    expect(renewed.url).toContain(`#key=${KEY.slice(1)}1`)
    await here.remove!(renewed)
    expect((await here.page(null, new AbortController().signal)).items).toEqual([])
    expect(calls).toEqual([
      'create public_read',
      'update read_link',
      'update read_link renew',
      'remove',
    ])
  })

  if (!hosted) {
    test('a refresh triggered by the local write waits for the bridge address', async () => {
      const w = world()
      const { here, channel } = seat(w, w.ann, { manages: true, published: true }, [])
      if (isUnsupported(here)) throw new Error(here.line)
      const bridge = w.ann.app!.p2pServer
      const links = bridge.frameLinks
      let publishing = true
      Object.assign(bridge, {
        frameLinks: async (room: string) => (publishing ? [] : links(room)),
      })
      const creating = here.save(null, { ...CONFIG, channel })
      const refreshing = here.page(null, new AbortController().signal)
      publishing = false
      const made = await creating
      expect(made.url).toContain('/widget/?id=')
      expect((await refreshing).items).toEqual([made])
    })

    test('an address without a private key is not a usable read link', () => {
      const row = roomFrameRow(
        'https://site.example',
        {
          id: 'f1',
          ch: 'c1',
          mode: 'read_link',
          on: true,
          composer: false,
          origins: CONFIG.origins,
          rev: 1,
        },
        [{ frame: 'f1', id: LINK_ID }]
      )
      expect(row.url).toBeNull()
    })

    test('a server that is not published here, or a member without Manage server, changes nothing', () => {
      const unpublished = seat(world(), world().ann, { manages: true, published: false }, [])
      if (isUnsupported(unpublished.here)) throw new Error(unpublished.here.line)
      expect(unpublished.here.facts.get().off).toBe('Publish this server on this site first.')
      const member = seat(world(), world().bob, { manages: false, published: true }, [])
      if (isUnsupported(member.here)) throw new Error(member.here.line)
      expect(member.here.facts.get().locked).toBe(
        'Only members with Manage server can change this.'
      )
    })
  }

  test('frames are off while the site turns widgets off', () => {
    const w = world()
    const { here } = seat(w, w.ann, { manages: true, published: true }, [])
    if (isUnsupported(here)) throw new Error(here.line)
    w.ann.account.store.setState({
      instance: { ...w.ann.account.store.getState().instance, widgets: false },
    } as never)
    expect(here.facts.get().off).toBe('Widgets are turned off for this site.')
  })
})
