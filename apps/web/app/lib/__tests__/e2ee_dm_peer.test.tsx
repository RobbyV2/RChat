import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { DeviceName, markOf } from '../../components/e2ee/e2ee_settings'
import { DmLock, HoldSheet, IntroDialog } from '../../components/e2ee/dm_lock'
import type { Device, Directory } from '../api/gen'
import { AccountProvider } from '../client/react'
import { ManualTime } from '../clock'
import { toggle, withLocal } from '../e2ee/dm_mode'
import { HostedDm, HostedServer, P2pDm, P2pRoom, type Place } from '../place/place'
import { Secret } from '../secret'
import { SYNC_EVENT } from '../e2ee/sync'
import { confirmHeldSend, dmLockOf, dmViewOf, watchDmPeer, type HeldSend } from '../slices/e2ee'
import type { InstanceInfo } from '../types'
import { dmWith, user } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const dm = dmWith(7, user('bob'))
const phone: Device = {
  id: 'phone',
  kind: 'device',
  username: 'bob',
  state: 'active',
  label: 'Phone',
  history_pub: '',
  signature_pub: '',
  cert: null,
  chat_list: null,
  created_at: 1,
  approved_at: null,
  revoked_at: null,
  revoked_reason: null,
}

const directory = (devices: Device[]) =>
  Response.json({
    identity_pub: devices.length ? 'bob-key' : null,
    identity_seq: devices.length ? 1 : null,
    rotations: [],
    account: null,
    devices,
  } satisfies Directory)

function openDm() {
  const a = testAccount('alice')
  const s = a.store.getState()
  a.store.setState({
    token: Secret.of('session'),
    settings: { ...s.settings, e2ee: true },
    instance: { e2ee: true } as InstanceInfo,
    e2ee: { ...s.e2ee, device: { id: 'alice-phone', state: 'active' } },
    view: { kind: 'dm', dmId: dm.id },
    dms: [dm],
  })
  return a
}

const page = (hidden = false) => Object.assign(new EventTarget(), { hidden })

test('the send prompt names the archive only when it can read the conversation', () => {
  const a = openDm()
  a.store.getState().e2eeIntro({ dm: dm.id, send: () => {} })
  const prompt = (key: string | null) => {
    a.store.setState(s => ({ settings: { ...s.settings, e2ee_compliance_key: key } }))
    Object.assign(a.store.getInitialState(), a.store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={a}>
        <IntroDialog />
      </AccountProvider>
    )
  }
  const personal = prompt(null)
  const archived = prompt('archive')
  expect(personal).toContain('Only you and the people')
  expect(personal).not.toContain('compliance archive')
  expect(archived).toContain('compliance archive')
  expect(archived).not.toContain('Only you and the people')
})

test('the application mark and name come from the certificate, even after revocation', () => {
  const a = openDm()
  const cert = {
    v: 2,
    app: { id: 'pixel', name: 'Pixel Board' },
    identity_seq: 2,
    issued_at: 1,
    sig: 'sig',
  }
  const row = (device: Device) =>
    renderToStaticMarkup(
      <AccountProvider session={a}>
        <DeviceName device={device} />
      </AccountProvider>
    )
  const revoked = { ...phone, cert, state: 'revoked', revoked_reason: 'retired' }
  const label = row(revoked)
  expect(label).toContain('data-e2ee-application')
  expect(label).toContain('Pixel Board')
  expect(label).toContain('an application of')
  expect(label).toContain('bob')
  expect(label).not.toContain('Phone')
  expect(markOf(revoked)).toBe('Revoked (retired)')
  expect(row(phone)).toBe('Phone')
})

test('each verified application in a DM needs its own acknowledgement', async () => {
  const a = openDm()
  const state = a.store.getState
  const apps = [
    { device: 'first', name: 'Pixel Board' },
    { device: 'second', name: 'Calendar' },
  ]
  const parsed = SYNC_EVENT.parse({
    kind: 'holds',
    gid: 'group',
    holds: {
      dmUnapproved: ['first', 'second'],
      dmApplications: apps,
      ownUnapproved: [],
      serverUnapproved: 0,
    },
  })
  if (!parsed.ok || parsed.value.kind !== 'holds') throw new Error('Missing hold event')
  const accepted: string[] = []
  const record = () => ({
    username: 'bob',
    first_aek: 'bob-key',
    identity_seq: 1,
    account_at: 1,
    approved_only: false,
    acked_devices: [...accepted],
    blocked_devices: [],
  })
  let sent = 0
  const hold: HeldSend = {
    dm: dm.id,
    peer: 'bob',
    reason: 'new_device',
    plain: () => {
      throw new Error('Unexpected plaintext send')
    },
    encrypted: () => {
      sent++
    },
  }
  a.store.setState({
    e2ee: {
      ...state().e2ee,
      hold,
      owned: true,
      trust: { bob: record() },
      dms: { [dm.id]: 'group' },
      peers: { bob: { live: ['first', 'second'], pending: [] } },
      holds: { group: parsed.value.holds },
    },
    e2eeConfirm: async (_, device) => {
      if (!device) throw new Error('Missing application')
      accepted.push(device.id)
      a.store.setState({ e2ee: { ...state().e2ee, trust: { bob: record() } } })
    },
  })
  for (const [i, app] of apps.entries()) {
    expect(sent).toBe(0)
    expect(dmViewOf(state(), dm).unackedApplication).toEqual(app)
    // React reads the store's initial snapshot during server rendering.
    Object.assign(a.store.getInitialState(), state())
    const markup = renderToStaticMarkup(
      <AccountProvider session={a}>
        <HoldSheet />
      </AccountProvider>
    )
    expect(markup).toContain(app.name)
    expect(markup).toContain('It can read new messages')
    expect(markup).not.toContain('Send without encryption')
    expect(state().e2ee.hold?.reason).toBe('new_device')
    state().e2eeHold(null)
    await confirmHeldSend(a, hold, app.device)
    expect(accepted).toHaveLength(i + 1)
  }
  expect(dmViewOf(state(), dm).unackedApplication).toBeUndefined()
  expect(state().e2ee.hold).toBeNull()
  expect(sent).toBe(1)
})

test('the composer shows the lock of the conversation on screen', () => {
  const a = openDm()
  const app = createPeerFixture(a, 'alice')
  const lock = (place: Place | null) =>
    renderToStaticMarkup(
      <AccountProvider session={a}>
        <DmLock place={place} />
      </AccountProvider>
    )
  expect(lock(HostedDm.open(a, dm.id))).toContain('data-dm-lock="disabled"')
  expect(lock(P2pDm.open(app, 'chat'))).toContain('data-dm-lock="always"')
  for (const place of [null, HostedServer.open(a, 'garden'), P2pRoom.open(app, 'room')]) {
    expect(lock(place)).toBe('')
  }
})

for (const on of [true, false]) {
  test(`the open DM recovers its ${on ? 'encrypted' : 'plain'} choice after device setup`, async () => {
    const a = openDm()
    const time = new ManualTime()
    let devices: Device[] = []
    let reads = 0
    a.api.send = async () => {
      reads++
      return directory(devices)
    }
    const s = a.store.getState
    const lock = () => toggle(dmLockOf(s(), dm.id), dmViewOf(s(), dm), 'bob')
    const e2ee = s().e2ee
    a.store.setState({ e2ee: { ...e2ee, modes: withLocal(e2ee.modes, dm.id, { encrypt: on }) } })
    const tab = page()
    const stop = watchDmPeer({ store: a.store, time }, 'bob', tab)
    await time.flush()
    expect(dmViewOf(s(), dm).known).toBe(true)
    expect(lock().disabled).toBe("bob hasn't set up encryption")

    devices = [{ ...phone, state: 'pending' }]
    await time.pass(2_000)
    expect(lock().disabled).toBe("bob hasn't set up encryption")
    devices = [phone]
    await time.pass(4_000)
    expect(lock()).toEqual({ on, disabled: null })
    expect(time.pending).toBe(0)
    tab.hidden = true
    tab.dispatchEvent(new Event('visibilitychange'))
    tab.hidden = false
    tab.dispatchEvent(new Event('visibilitychange'))
    await time.pass(120_000)
    expect(reads).toBe(3)
    stop()
  })
}

test('missing device reads back off, run one at a time and stop when the view closes', async () => {
  const a = openDm()
  const time = new ManualTime()
  const pending = Promise.withResolvers<Response>()
  const at: number[] = []
  a.api.send = async () => {
    at.push(time.elapsed())
    if (at.length === 8) return pending.promise
    throw new Error('offline')
  }
  const stop = watchDmPeer({ store: a.store, time }, 'bob', page())
  await time.pass(250_000)
  expect(at).toEqual([0, 2_000, 6_000, 14_000, 30_000, 62_000, 122_000, 182_000])
  stop()
  pending.resolve(directory([]))
  await time.pass(120_000)
  expect(at).toHaveLength(8)
  expect(time.pending).toBe(0)
})

test('a hidden DM waits for visibility and leaving it cancels the next read', async () => {
  const a = openDm()
  const time = new ManualTime()
  const tab = page(true)
  let reads = 0
  a.api.send = async () => {
    reads++
    return directory([])
  }
  const stop = watchDmPeer({ store: a.store, time }, 'bob', tab)
  await time.pass(60_000)
  expect(reads).toBe(0)
  tab.hidden = false
  tab.dispatchEvent(new Event('visibilitychange'))
  await time.pass(2_000)
  expect(reads).toBe(2)
  tab.hidden = true
  tab.dispatchEvent(new Event('visibilitychange'))
  await time.pass(60_000)
  expect(reads).toBe(2)
  tab.hidden = false
  tab.dispatchEvent(new Event('visibilitychange'))
  await time.flush()
  expect(reads).toBe(3)
  stop()
  tab.dispatchEvent(new Event('visibilitychange'))
  await time.pass(60_000)
  expect(reads).toBe(3)
  expect(time.pending).toBe(0)
})

test('simultaneous peer reads share a lookup and a device event supersedes its answer', async () => {
  const a = openDm()
  const slow = Promise.withResolvers<Response>()
  let reads = 0
  a.api.send = async () => (++reads === 1 ? slow.promise : directory([phone]))
  const s = a.store.getState
  const first = s().e2eePeer('bob')
  const second = s().e2eePeer('bob')
  expect(reads).toBe(1)
  s().applyWsEvent({ type: 'e2ee_device', username: 'bob', device_id: phone.id, state: 'active' })
  expect((await s().e2eePeer('bob'))?.devices).toEqual([phone])
  slow.resolve(directory([]))
  expect(await Promise.all([first, second])).toEqual([null, null])
  expect(reads).toBe(2)
  expect(s().e2ee.peers.bob.live).toEqual([phone.id])
})

test('a directory answer after sign-out cannot repopulate peer devices', async () => {
  const a = openDm()
  const slow = Promise.withResolvers<Response>()
  a.api.send = () => slow.promise
  const reading = a.store.getState().e2eePeer('bob')
  a.store.setState({ me: null, token: null })
  slow.resolve(directory([phone]))
  expect(await reading).toBeNull()
  expect(a.store.getState().e2ee.peers.bob).toBeUndefined()
})
