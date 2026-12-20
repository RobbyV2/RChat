import { cryptoModule, ready as cryptoReady } from '../crypto/load'
import { loadPermissionRules, rulesBase } from '../perms_load'
import { core, p2pModule, ready as coreReady, type AclRoomsCore } from './core_load'
import { serveSession, type SessionJob } from './session_port'
import { serveCommand, type CommandJob, type RoleJob } from './command_port'
import { hashBlob } from './hashing'
import { runKdfJob, type KdfJob } from './kdf_job'
import { serveRoomPort, type RoomJob, type RoomError } from './room_port'
import { serveAcl, type HostReply, type HostRequest } from './resolve_host'
import { time } from '../platform/time'
import { pageLink } from '../e2ee/device_host'
import { engine, serve, webEngineDeps, type Engine } from '../e2ee/engine'
import { isFrameJob, onTransform, runFrameJob, type TransformEvent } from '../sfu/e2ee.worker'

// The P2P worker, off the main thread. One script for every job, so the bundler gives every
// instance the same bootstrap URL (two worker scripts behind one bootstrap URL can get each
// other's code in Chromium).
// - The node's session engines. Each link uses one dedicated MessagePort.
// - Signed server changes are planned in Rust against the room's locked snapshot.
// - Hashing attachments, so a large file never blocks the UI. In: `{id, file}`; out:
//   `{id, progress: [done, total]}`, then `{id, ok: Hashed}` or `{id, err}`.
// - This worker's sub-workers each serve one ACL port.
// - The ACL evaluator of P2P servers (resolve_host.ts): the module's rooms, kept between
//   requests, with the account's limits (`{op: 'local'}`, first). In: `{id, op, room, ...}`.
// - The passphrase key where WebAssembly can't make it (kdf_job.ts). In: `{id, kdf}`.
// - The MLS engine of the device's encryption, in the worker of the tab that owns it
//   (e2ee/engine.ts). In: `{e2ee: {id, method, args}}`; out: `{e2ee: {id, ok, value | error}}`.
//   Its requests to the instance go out through the page: out `{e2ee: {ask: {id, route, args}}}`,
//   in `{e2ee: {told: {id, ok, value | error, status}}}`; its news: out `{e2ee: {event}}`.
// - Call frame transforms (sfu/e2ee.worker.ts): `rtctransform` events, or `{sframe, readable,
//   writable, port}` where only Chromium's older encoded streams exist.

interface HashJob {
  id: number
  file: Blob
  // Where the built modules are served, as the page knows it.
  base?: string
  compiled?: WebAssembly.Module
}

const post = (m: unknown) =>
  (self as unknown as { postMessage: (m: unknown) => void }).postMessage(m)

// The ACL evaluator decides through the shared permission rules and hashes through the crypto
// module: the page says where they are, and requests wait for the load. A failed load is reported as `{id: 0, err}`, so the page
// evaluates in its own thread instead.
let rules: Promise<void> = Promise.reject(new Error('no permission rules'))
rules.catch(() => {})
const RULES_FAILED = 'The permission rules could not load'
let rooms: AclRoomsCore | null = null

const roomRequest = (m: HostRequest, post: (r: HostReply) => void) => {
  if (m.op === 'rules') {
    rules = Promise.all([
      loadPermissionRules(m.base),
      cryptoReady(cryptoModule(m.base)),
      coreReady(p2pModule(m.base, undefined, m.compiled)),
    ]).then(() => {})
    rules.catch(() => post({ id: 0, err: RULES_FAILED }))
  } else
    void rules.then(
      () => serveAcl((rooms ??= new (core().AclRooms)()), m, post),
      () => post({ id: m.id, err: RULES_FAILED })
    )
}

// Start the same worker bootstrap as the parent. All application data goes
// straight to the child over the transferred port, without a second clone.
const children = new Map<number, Worker>()
function evaluator(id: number, port?: MessagePort) {
  const remove = () => {
    children.get(id)?.terminate()
    children.delete(id)
  }
  if (!port) return remove()
  const lost = () => {
    remove()
    post({ lostEvaluator: id } satisfies RoomError)
  }
  try {
    const child = new Worker(new URL(self.location?.href ?? import.meta.url))
    children.set(id, child)
    child.onerror = e => {
      e.preventDefault()
      lost()
    }
    child.onmessageerror = lost
    child.postMessage({ roomPort: port } satisfies RoomJob, [port])
  } catch {
    port.close()
    lost()
  }
}

const hash = ({ id, file }: HashJob) => {
  let last = 0
  hashBlob(file, (done, total) => {
    const now = time().now()
    if (done === total || now - last > 100) {
      last = now
      post({ id, progress: [done, total] })
    }
  }).then(
    ok => post({ id, ok }),
    (err: unknown) => post({ id, err: err instanceof Error ? err.message : String(err) })
  )
}

let mls: Engine | null = null
// The page that owns the device: the requests the device makes and the news it gives.
const page = pageLink(post)

const scope = self as unknown as { onrtctransform: ((e: TransformEvent) => void) | null }
scope.onrtctransform = onTransform

self.onmessage = (
  e: MessageEvent<
    HashJob | SessionJob | CommandJob | RoleJob | RoomJob | HostRequest | KdfJob | { e2ee: unknown }
  >
) => {
  const m = e.data
  if (isFrameJob(m)) {
    if (m.readable && m.writable) runFrameJob(m, { readable: m.readable, writable: m.writable })
  } else if ('evaluator' in m) {
    evaluator(m.evaluator, m.port)
  } else if ('roomPort' in m) {
    serveRoomPort(m.roomPort, roomRequest)
  } else if ('commandPort' in m) {
    void serveCommand(m)
  } else if ('sessionPort' in m) {
    void coreReady(p2pModule(m.base, undefined, m.compiled)).then(
      () => serveSession(m.sessionPort),
      () => {
        m.sessionPort.postMessage({ op: 'lost' })
        m.sessionPort.close()
      }
    )
  } else if ('e2ee' in m) {
    if (!page.told(m.e2ee)) serve((mls ??= engine({ ...webEngineDeps(), page })), m, post)
  } else if ('op' in m) roomRequest(m, post)
  else if ('kdf' in m) void runKdfJob(m, post)
  else
    void Promise.all([
      cryptoReady(m.base === undefined ? undefined : cryptoModule(m.base)),
      coreReady(p2pModule(m.base ?? rulesBase(), undefined, m.compiled)),
    ]).then(
      () => hash(m),
      () => post({ id: m.id, err: "Couldn't read the file" })
    )
}
