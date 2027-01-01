import 'fake-indexeddb/auto'
import { readFileSync } from 'node:fs'
import { ManualTime } from '../clock'
import { scopeOf } from '../e2ee/mls_client'
import { wipe } from '../e2ee/storage'
import type { MeshLink, MeshNode } from '../mesh'
import { bindScope } from '../mesh_peer/access'
import { clearKeys, exchange } from '../mesh_peer/exchange'
import { PeerRoom, type PeerLine } from '../mesh_peer/room'
import type { PeerRules } from '../mesh_peer/rules'
import type { P2pApp } from '../p2p/app/runtime'
import { dmRoomId } from '../p2p/dm'
import { keyId, newKeyPair, peerId, signCert, signHcert, upgradeStatement } from '../p2p/keys'
import { Session, type Pipe } from '../p2p/session'
import { own } from './helpers/fixture'
import { built } from './helpers/perms'
import { ManualClock, pipePair, waitFor } from './p2p_net'

export const epoch = 1767225600

export async function meshWasm() {
  const wasm = (await import(built('rchat_network_wasm.js'))) as PeerRules & {
    initSync(o: { module: Uint8Array }): void
  }
  wasm.initSync({ module: readFileSync(built('rchat_network_wasm_bg.wasm')) })
  return wasm
}

export function device() {
  const ik = newKeyPair()
  const dk = newKeyPair()
  const cert = signCert(ik, dk.pk, 1, 'test')
  const hybrid = { up: upgradeStatement(ik), hcert: signHcert(ik, dk) }
  return { ik, dk, cert, hybrid, peer: peerId(dk.pk) }
}

type Device = ReturnType<typeof device>

export function connect(me: Device, pipe: Pipe, role: 'initiator' | 'responder') {
  const session = own(
    new Session({
      me,
      pipe,
      role,
      clock: new ManualClock(),
      hello: () => ({ t: 'hello' }),
      onHello: () => true,
    }),
    s => s.close('closed')
  )
  session.start()
  return session
}

export function scope(me: Device, session: Session) {
  const ik = keyId(me.ik.pk)
  const remote = session.remote!
  const room = dmRoomId(ik, remote.ik)
  const chat = { room, peer: remote.ik }
  const state = {
    account: 'local',
    enabled: true,
    home: true,
    me: ik,
    ik,
    quantum: {},
    chat,
    rooms: { [room]: { peer: remote.ik } },
  }
  const mark = new AbortController()
  const time = new ManualTime(epoch * 1000)
  const subscribe = () => () => {}
  const app = {
    node: {
      ik,
      dk: keyId(me.dk.pk),
      deviceProof: me.hybrid,
      author: () => me,
      identityPin: () => remote.hk,
      allReady: () => [session],
      anyDevicesOf: (id: string) => ({
        certs: [id === ik ? me.cert : remote.cert],
        revocations: [],
      }),
      contact: () => ({ state: 'mutual' }),
      sendingPaused: async () => false,
    },
    owner: {
      mode: 'shown',
      identities: { viewed: () => app, subscribe },
      conn: { origin: 'https://' + keyId(me.dk.pk) + '.test' },
      keys: { exactAccount: () => ik },
      lifetime: { sessionMark: () => mark.signal },
      time,
      store: {
        subscribe,
        getState: () => ({
          instance: { id: 'local' },
          me: { username: 'local' },
          token: true,
          settings: { p2p: true },
          e2ee: {},
        }),
      },
    },
    dms: { writable: async () => true },
    store: {},
    useP2p: { subscribe, getState: () => state },
    isCurrent: () => true,
  } as unknown as P2pApp
  return { bound: bindScope(app, chat, session), mark, time }
}

// A real v2 session between two local devices. The connector test supplies
// the already-reviewed link. No raw packet or transmission token is minted
// by test code.
export async function startTestRoom(link: MeshLink, node: MeshNode, signal: AbortSignal) {
  const rules = await meshWasm()
  const a = device()
  const b = device()
  const pipes = pipePair(a.peer, b.peer)
  const right = connect(b, pipes.b, 'responder')
  const left = connect(a, pipes.a, 'initiator')
  await waitFor(() => left.state === 'ready' && right.state === 'ready', 'room devices', 2000)
  const local = scope(a, left)
  const remote = scope(b, right)
  const account = local.bound.app.owner
  const storage = own(scopeOf(account.conn.origin, 'local'), wipe)
  const lines: PeerLine[] = []
  const stopped: string[] = []
  const [room, keys] = await Promise.all([
    PeerRoom.start(
      local.bound,
      rules,
      link,
      node,
      signal,
      line => lines.push(line),
      reason => {
        stopped.push(reason)
        link.close()
      }
    ),
    exchange(remote.bound, rules, AbortSignal.any([signal, AbortSignal.timeout(3000)])),
  ])
  own(room, r => r.close())
  own(keys, clearKeys)
  left.close('closed')
  return { room, keys, lines, mark: local.mark, time: local.time, account, storage, stopped }
}
