import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AttachmentList } from '../../components/p2p/p2p_files'
import type { Attachment } from '../p2p/content'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { featureAt, isUnsupported } from '../place/feature'
import { fileExpiry, roomChoice } from '../place/file_expiry'
import type { UploadExpiry, UploadExpiryState } from '../upload_expiry'
import { serverDetail } from './fixtures'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld, type Seat } from './helpers/place_contract'

const DAY = 86400

const hostedState = (choice: UploadExpiry): UploadExpiryState => ({
  upload_expiry: choice,
  upload_ttl:
    choice.mode === 'custom' ? (choice.seconds ?? null) : choice.mode === 'never' ? null : DAY,
  kept: { bytes: 0, limit: 0, full: false },
  owner_kept: null,
  extended: null,
})

// A seat of a server or room whose files stay 7 days, and what its saves asked for.
const seat = (world: ContractWorld, who: Seat, perms: number, saved: unknown[]) => {
  const { place, account } = who
  if (place.kind === 'hostedServer') {
    account.store.setState({ servers: { [world.server]: serverDetail(world.server) } } as never)
    answerOp(account.api, ops.get_upload_expiry, async () =>
      hostedState({ mode: 'custom', seconds: 7 * DAY })
    )
    answerOp(account.api, ops.set_upload_expiry, async ({ body }) => {
      saved.push(body)
      return hostedState(body as UploadExpiry)
    })
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      me: 'join',
      perms,
      readOnly: null,
      fileKeep: 7 * DAY,
      members: [],
    }
    const state = { servers: { [world.room]: view as unknown as ServerView }, me: who.name }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pServer, {
      setFileKeep: async (_room: string, keep: number) => {
        saved.push(keep)
        return perms & P.ManageServer ? null : "You can't do that"
      },
    })
  }
  return featureAt(fileExpiry, place)
}

placeContract(fileExpiry, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no file expiry of its own', () => {
      const here = seat(world(), world().ann, 0, [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'

  test('reading the facts twice returns the same snapshot', () => {
    const here = seat(world(), world().ann, P.ManageServer, [])
    if (isUnsupported(here)) throw new Error(here.line)
    expect(here.facts.get()).toBe(here.facts.get())
  })

  test('the saved time loads as one choice, and a new one saves', async () => {
    const saved: unknown[] = []
    const here = seat(world(), world().ann, P.ManageServer, saved)
    if (isUnsupported(here)) throw new Error(here.line)
    const facts = here.facts.get()
    expect(facts.editable).toBe(true)
    expect(facts.base === null).toBe(!hosted)
    expect(facts.covers).toBe(hosted ? 'new' : 'all')
    const first = await here.load()
    expect(first.choice).toEqual({ mode: 'custom', seconds: 7 * DAY })
    expect(first.lifetime(facts.cap, facts.base ?? 0)).toBe(7 * DAY)
    const next = await here.save({ mode: 'never', seconds: null })
    expect(next.choice).toEqual({ mode: 'never', seconds: null })
    expect(next.lifetime(0, facts.base ?? 0)).toBeNull()
    expect(saved).toEqual(hosted ? [{ mode: 'never', seconds: null }] : [0])
    await here.save({ mode: 'custom', seconds: 3600 })
    expect(saved[1]).toEqual(hosted ? { mode: 'custom', seconds: 3600 } : 3600)
  })

  if (!hosted)
    test('a member without Manage server reads the time and may not change it', async () => {
      const here = seat(world(), world().bob, P.SendMessages, [])
      if (isUnsupported(here)) throw new Error(here.line)
      expect(here.facts.get().editable).toBe(false)
      expect((await here.load()).choice).toEqual(roomChoice(7 * DAY))
      let refused: unknown = null
      await here.save({ mode: 'never', seconds: null }).catch((e: unknown) => (refused = e))
      expect(refused instanceof Error).toBe(true)
    })
})

test("files past the room's time show as expired, with nothing to fetch", () => {
  const att = [
    { h: 'a', size: 10, blocks: 1, name: 'one.txt', mime: 'text/plain' },
    { h: 'b', size: 10, blocks: 1, name: 'two.txt', mime: 'text/plain' },
  ] as Attachment[]
  const html = renderToStaticMarkup(<AttachmentList att={att} canFetch expired />)
  expect(html.match(/data-file-expired/g)).toHaveLength(2)
  expect(html).toContain('This file expired')
  expect(html).not.toContain('one.txt')
  expect(html).not.toContain('data-p2p-file')
})
