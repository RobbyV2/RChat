// One group worked by devices in the wasm module (this process) and by the delivery service's
// native view (`cargo run -p rchat-e2ee --example ds_check`, or the binary `DS_CHECK` names).
// Run after `bun run build:wasm`. Prints `interop ok`.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hex, unhex } from '../../../apps/web/app/lib/e2ee/bytes'
import { encodeRChatGroup } from '../../../apps/web/app/lib/e2ee/certs'
import { E2EE_MODULE, type E2eeWasm } from '../../../apps/web/app/lib/e2ee/wasm'

const root = join(fileURLToPath(new URL('.', import.meta.url)), '../../..')
const built = (file: string) => join(root, 'apps/web/public/wasm', file)

const wasm = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
  initSync: (init: { module: Uint8Array }) => unknown
}
wasm.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })

const check = (ok: boolean, what: string) => {
  if (!ok) throw new Error(`interop failed: ${what}`)
}
const bytes = (s: string) => {
  const b = unhex(s)
  if (!b) throw new Error('not hex')
  return b
}

const command = process.env.DS_CHECK
  ? [process.env.DS_CHECK]
  : ['cargo', 'run', '-q', '-p', 'rchat-e2ee', '--example', 'ds_check']
const ds = Bun.spawn(command, { cwd: root, stdin: 'pipe', stdout: 'pipe', stderr: 'inherit' })
const reader = ds.stdout.getReader()
const decoder = new TextDecoder()
let buffered = ''
const line = async (): Promise<Record<string, unknown>> => {
  while (!buffered.includes('\n')) {
    const { value, done } = await reader.read()
    if (done) throw new Error('the delivery service ended')
    buffered += decoder.decode(value, { stream: true })
  }
  const at = buffered.indexOf('\n')
  const text = buffered.slice(0, at)
  buffered = buffered.slice(at + 1)
  return JSON.parse(text) as Record<string, unknown>
}
const ask = async <T>(req: Record<string, unknown>): Promise<T> => {
  ds.stdin.write(JSON.stringify(req) + '\n')
  await ds.stdin.flush()
  const reply = await line()
  if (typeof reply.error === 'string') throw new Error(`${String(req.op)}: ${reply.error}`)
  return reply as T
}

interface State {
  epoch: number
  leaves: { index: number; username: string; device_id: string; signature_pub: string }[]
  tree: string
}
interface CommitReply {
  external: boolean
  added: number
  removed: number[]
  removes_by_value: number[]
  path: boolean
}
type Leaves = { index: number; username: string; device_id: string; signature_pub: string }[]

try {
  const dsPub = bytes((await line()).ds_pub as string)
  const gid = new Uint8Array(16).fill(7)
  const ext = encodeRChatGroup({
    instance: 'chat.example',
    audience: 1,
    spaceId: '09'.repeat(16),
    generation: 1,
    compliance: false,
    public: false,
    complianceKey: '',
  })
  const now = Math.floor(Date.now() / 1000)
  const same = (device: InstanceType<E2eeWasm['MlsDevice']>, state: State) => {
    const leaves = (JSON.parse(device.members(gid)) as Leaves).map(
      ({ index, username, device_id, signature_pub }) => ({
        index,
        username,
        device_id,
        signature_pub,
      })
    )
    return device.epoch(gid) === state.epoch && Bun.deepEquals(leaves, state.leaves)
  }

  // A group made in wasm, tracked natively.
  const alice = new wasm.MlsDevice('alice', '01'.repeat(16))
  const made = alice.createGroup(gid, ext, dsPub)
  const created = await ask<{
    gid: string
    creator: string
    instance: string
    ds_is_sender: boolean
  }>({ op: 'created', group_info: hex(made.groupInfo), tree: hex(made.tree) })
  check(created.gid === hex(gid) && created.creator === 'alice', 'the native view reads the group')
  check(created.instance === 'chat.example' && created.ds_is_sender, 'the binding and the sender')

  // The service proposes a device, wasm commits, the service checks and merges, wasm joins.
  const bob = new wasm.MlsDevice('bob', '02'.repeat(16))
  const kp = bob.keyPackage(false, now, 56)
  const add = await ask<{ proposal: string; ref: string; kp_ref: string }>({
    op: 'add',
    kp: hex(kp),
  })
  const read = JSON.parse(alice.stage(gid, bytes(add.proposal))) as { kind: string; ref: string }
  check(read.kind === 'proposal' && read.ref === add.ref, 'wasm reads the native proposal')
  const first = alice.commitRefs(gid, JSON.stringify([add.ref]), false)
  const firstReply = await ask<CommitReply>({
    op: 'commit',
    commit: hex(first.commit),
    group_info: hex(first.groupInfo),
  })
  check(firstReply.added === 1 && !firstReply.path && !firstReply.external, 'a path-less add')
  alice.confirm(gid)
  const welcome = first.welcome
  if (!welcome) throw new Error('interop failed: no Welcome')
  const { parts } = await ask<{ parts: { ref: string; welcome: string }[] }>({
    op: 'trim',
    welcome: hex(welcome),
  })
  check(parts.length === 1 && parts[0].ref === add.kp_ref, 'one Welcome part for the device')
  let state = await ask<State>({ op: 'state' })
  const joined = JSON.parse(bob.joinWelcome(bytes(parts[0].welcome), bytes(state.tree))) as {
    gid: string
    ext: string
    external_senders: string[]
  }
  check(joined.gid === hex(gid) && joined.ext === hex(ext), 'the joiner reads the binding')
  check(joined.external_senders[0] === hex(dsPub), 'the joiner reads the external sender')
  check(state.epoch === 1 && same(alice, state) && same(bob, state), 'epoch 1 agrees')
  check(alice.exports(gid) === bob.exports(gid), 'both devices export the same secrets')

  // The second device lost its state and joins again with a commit of its own.
  const again = new wasm.MlsDevice('bob', '02'.repeat(16), bob.signerSecret())
  const oldLeaf = bob.ownLeaf(gid)
  const rejoin = again.externalJoin(first.groupInfo, bytes(state.tree))
  const rejoinReply = await ask<CommitReply>({
    op: 'commit',
    commit: hex(rejoin.commit),
    group_info: hex(rejoin.groupInfo),
  })
  check(rejoinReply.external, 'the native view sees an external commit')
  check(Bun.deepEquals(rejoinReply.removes_by_value, [oldLeaf]), 'it removes the old leaf')
  again.confirm(gid)
  const seen = JSON.parse(alice.stage(gid, rejoin.commit)) as { kind: string }
  check(seen.kind === 'commit', 'wasm reads the external commit')
  alice.merge(gid)
  state = await ask<State>({ op: 'state' })
  check(state.epoch === 2 && state.leaves.length === 2, 'epoch 2 has two leaves')
  check(same(alice, state) && same(again, state), 'epoch 2 agrees')
  check(alice.exports(gid) === again.exports(gid), 'the secrets agree after the rejoin')

  // The service removes the device; a state kept as a blob carries on.
  const kept = new wasm.MlsDevice('alice', '01'.repeat(16), alice.signerSecret())
  check(hex(kept.importGroup(alice.exportGroup(gid))) === hex(gid), 'the blob reads back')
  const remove = await ask<{ proposal: string; ref: string }>({
    op: 'remove',
    leaf: again.ownLeaf(gid),
  })
  kept.stage(gid, bytes(remove.proposal))
  const last = kept.commitRefs(gid, JSON.stringify([remove.ref]), false)
  const lastReply = await ask<CommitReply>({
    op: 'commit',
    commit: hex(last.commit),
    group_info: hex(last.groupInfo),
  })
  check(lastReply.removed.length === 1 && lastReply.path, 'a removal with a path')
  kept.confirm(gid)
  state = await ask<State>({ op: 'state' })
  check(state.epoch === 3 && state.leaves.length === 1 && same(kept, state), 'epoch 3 agrees')
  console.log('interop ok')
} finally {
  ds.stdin.end()
  ds.kill()
}
