import type { AdmitOpts } from './acl/admit'
import type { AclRoom } from './acl_room'
import { cryptoModule, ready as cryptoReady } from '../crypto/load'
import { loadPermissionRules, rulesBase } from '../perms_load'
import { p2pModule, ready as coreReady } from './core_load'
import { hashBlob } from './hashing'
import { runKdfJob, type KdfJob } from './kdf_job'
import { serveAcl, type HostRequest } from './resolve_host'
import { time } from '../platform/time'
import { pageLink } from '../e2ee/device_host'
import { engine, serve, webEngineDeps, type Engine } from '../e2ee/engine'
import { isFrameJob, onTransform, runFrameJob, type TransformEvent } from '../sfu/e2ee.worker'
import { runSigJob, type SigJob } from './keys'
import {
  poolSize,
  verifyPool,
  type Verified,
  type VerifyPool,
  type VerifyWorker,
} from './verify_pool'

// The P2P worker, off the main thread. One script for every job, so the bundler gives every
// instance the same bootstrap URL (two worker scripts behind one bootstrap URL can get each
// other's code in Chromium).
// - Hashing attachments, so a large file never blocks the UI. In: `{id, file}`; out:
//   `{id, progress: [done, total]}`, then `{id, ok: Hashed}` or `{id, err}`.
// - The ACL evaluator of P2P servers (resolve_host.ts): an AclRoom per room, kept between
//   requests, with the account's limits (`{op: 'local'}`, first). In: `{id, op, room, ...}`.
// - The passphrase key where WebAssembly can't make it (kdf_job.ts). In: `{id, kdf}`.
// - The MLS engine of the device's encryption, in the worker of the tab that owns it
//   (e2ee/engine.ts). In: `{e2ee: {id, method, args}}`; out: `{e2ee: {id, ok, value | error}}`.
//   Its requests to the instance go out through the page: out `{e2ee: {ask: {id, route, args}}}`,
//   in `{e2ee: {told: {id, ok, value | error, status}}}`; its news: out `{e2ee: {event}}`.
// - Call frame transforms (sfu/e2ee.worker.ts): `rtctransform` events, or `{sframe, readable,
//   writable, port}` where only Chromium's older encoded streams exist.
// - Signature checks of a batch (verify_pool.ts), for the ACL evaluator, which runs them across
//   copies of this worker. In: `{verify: {id, jobs, base}}`; out: `{verified: {id, ok}}`.

interface HashJob {
  id: number
  file: Blob
  // Where the built modules are served, as the page knows it.
  base?: string
}

const post = (m: unknown) =>
  (self as unknown as { postMessage: (m: unknown) => void }).postMessage(m)

// The ACL evaluator decides through the shared permission rules and hashes through the crypto
// module: the page says where they are, and requests wait for the load. A failed load is reported as `{id: 0, err}`, so the page
// evaluates in its own thread instead.
let rules: Promise<void> = Promise.reject(new Error('no permission rules'))
rules.catch(() => {})
const RULES_FAILED = 'The permission rules could not load'
const rooms = new Map<string, AclRoom>()
const opts: Partial<AdmitOpts> = {}
// The evaluator's pool of signature checkers, copies of this worker made when a batch needs them.
let pool: VerifyPool | null = null
const cores = () => (self as unknown as { navigator?: { hardwareConcurrency?: number } }).navigator
const poolFor = (base: string) =>
  verifyPool(
    () => new Worker((self as unknown as { location: Location }).location.href) as VerifyWorker,
    poolSize(cores()?.hardwareConcurrency),
    base
  )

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

type VerifyJob = { verify: { id: number; jobs: SigJob[]; base?: string } }

self.onmessage = (
  e: MessageEvent<HashJob | HostRequest | KdfJob | { e2ee: unknown } | VerifyJob>
) => {
  const m = e.data
  if ('verify' in m) {
    const { id, jobs, base } = m.verify
    void Promise.all([
      cryptoReady(base === undefined ? undefined : cryptoModule(base)),
      coreReady(p2pModule(base ?? rulesBase())),
    ]).then(
      () => post({ verified: { id, ok: jobs.map(runSigJob) } } satisfies Verified),
      (err: unknown) => post({ verified: { id, err: String(err) } } satisfies Verified)
    )
  } else if (isFrameJob(m)) {
    if (m.readable && m.writable) runFrameJob(m, { readable: m.readable, writable: m.writable })
  } else if ('e2ee' in m) {
    if (!page.told(m.e2ee)) serve((mls ??= engine({ ...webEngineDeps(), page })), m, post)
  } else if ('op' in m && m.op === 'rules') {
    rules = Promise.all([
      loadPermissionRules(m.base),
      cryptoReady(cryptoModule(m.base)),
      coreReady(p2pModule(m.base)),
    ]).then(() => {})
    rules.catch(() => post({ id: 0, err: RULES_FAILED }))
    pool?.end()
    pool = typeof Worker === 'undefined' ? null : poolFor(m.base)
  } else if ('op' in m)
    void rules.then(
      () => serveAcl(rooms, m, post, opts, pool),
      () => post({ id: m.id, err: RULES_FAILED })
    )
  else if ('kdf' in m) void runKdfJob(m, post)
  else
    void Promise.all([
      cryptoReady(m.base === undefined ? undefined : cryptoModule(m.base)),
      coreReady(p2pModule(m.base ?? rulesBase())),
    ]).then(
      () => hash(m),
      () => post({ id: m.id, err: "Couldn't read the file" })
    )
}
