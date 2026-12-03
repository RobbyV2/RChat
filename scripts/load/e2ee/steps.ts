// The client's MLS steps at one group size, replayed from the groups
// `cargo bench -p rchat-e2ee --bench mls -- fixtures <dir>` writes. Each step starts from the
// saved group, so every number is one step on the group as the fixture made it. Runs in bun
// (`bench_bun.ts`) and in Chromium (`bench_chrome.ts`).
import { b64u, hex, unhex } from '../../../apps/web/app/lib/e2ee/bytes'
import { open, seal, type AadFields, type Inner } from '../../../apps/web/app/lib/e2ee/envelope'
import type { E2eeWasm, MlsDevice } from '../../../apps/web/app/lib/e2ee/wasm'

export interface Saved {
  username: string
  device_id: string
  secret: string
}

export interface Manifest {
  n: number
  gid: string
  creator: Saved
  member: Saved
  adds: number
  remove: boolean
}

export type Read = (name: string) => Promise<Uint8Array>
export type Result = Record<string, number>

const ENVELOPE_ROUNDS = 200

const bytes = (s: string) => {
  const b = unhex(s)
  if (!b) throw new Error('fixture: not hex')
  return b
}

const round = (ms: number) => Math.round(ms * 1000) / 1000

export const steps = async (wasm: E2eeWasm, m: Manifest, read: Read): Promise<Result> => {
  const gid = bytes(m.gid)
  const [creator, member, packages, welcome, tree, groupInfo] = await Promise.all(
    ['creator', 'member', 'packages', 'welcome', 'tree', 'group_info'].map(f => read(`${f}.bin`))
  )
  const adds = await Promise.all(Array.from({ length: m.adds }, (_, i) => read(`add_${i}.bin`)))
  const remove = m.remove ? await read('remove.bin') : null
  const device = (s: Saved, group?: Uint8Array) => {
    const d = new wasm.MlsDevice(s.username, s.device_id, bytes(s.secret))
    if (group) d.importGroup(group)
    return d
  }
  const time = <T>(f: () => T): [T, number] => {
    const t = performance.now()
    const v = f()
    return [v, round(performance.now() - t)]
  }
  const out: Result = {}
  const commit = (label: string, proposals: Uint8Array[], path: boolean) => {
    const a = device(m.creator, creator)
    const b = device(m.member, member)
    const [made, build] = time(() => {
      if (!proposals.length) return a.selfUpdate(gid, '[]')
      const refs = proposals.map(p => (JSON.parse(a.stage(gid, p)) as { ref: string }).ref)
      return a.commitRefs(gid, JSON.stringify(refs), path)
    })
    const [, process] = time(() => {
      for (const p of proposals) b.stage(gid, p)
      b.stage(gid, made.commit)
      b.merge(gid)
    })
    out[`${label}_build_ms`] = build
    out[`${label}_process_ms`] = process
    out[`${label}_bytes`] = made.commit.length
    for (const d of [made, a, b]) d.free()
  }

  const joiner = device(m.member)
  joiner.importPackages(packages)
  out.join_welcome_ms = time(() => joiner.joinWelcome(welcome, tree))[1]
  joiner.free()
  const maker = device(m.creator)
  out.keypackage_ms = time(() => maker.keyPackage(false, Math.floor(Date.now() / 1000), 56))[1]
  maker.free()

  commit('self_update', [], true)
  commit('add_ten', adds, false)
  commit('add_one', adds.slice(0, 1), false)
  if (remove) commit('remove_one', [remove], true)

  const x = new wasm.MlsDevice('erin', 'ee'.repeat(16))
  const b = device(m.member, member)
  const [ext, build] = time(() => x.externalJoin(groupInfo, tree))
  out.external_build_ms = build
  out.external_process_ms = time(() => {
    b.stage(gid, ext.commit)
    b.merge(gid)
  })[1]
  out.external_bytes = ext.commit.length
  for (const d of [ext, x, b]) d.free()

  Object.assign(out, await envelope(device(m.creator, creator), gid, m.creator))
  return out
}

const envelope = async (a: MlsDevice, gid: Uint8Array, who: Saved): Promise<Result> => {
  const exports = JSON.parse(a.exports(gid)) as { epoch: number; content: string }
  const f: AadFields = {
    group: hex(gid),
    epoch: exports.epoch,
    leaf: 0,
    timer: 0,
    window: 0,
    row: 1,
    scope: 'd:1',
    threadRoot: 0,
    target: 0,
  }
  const inner: Inner = {
    v: 1,
    k: 'msg',
    id: 'bench',
    ts: Date.now(),
    from: { u: who.username, d: who.device_id },
    exp: 0,
    fk: b64u(new Uint8Array(32).fill(3)),
    text: 'x'.repeat(860),
  }
  const root = bytes(exports.content)
  const sign = async (msg: Uint8Array) => a.sign(msg)
  let sealed: { env: string; frank: string } | null = null
  let t = performance.now()
  for (let i = 0; i < ENVELOPE_ROUNDS; i++)
    sealed = await seal({ root, f, inner, sign, pad: 'standard' })
  const sealMs = round((performance.now() - t) / ENVELOPE_ROUNDS)
  if (!sealed) throw new Error('envelope: did not seal')
  const signer = { pub: a.signaturePub(), username: who.username, device: who.device_id }
  t = performance.now()
  for (let i = 0; i < ENVELOPE_ROUNDS; i++) {
    const opened = await open({ root, env: sealed.env, f, frank: sealed.frank, signer })
    if (!opened.ok) throw new Error(`envelope: ${opened.reason}`)
  }
  const openMs = round((performance.now() - t) / ENVELOPE_ROUNDS)
  a.free()
  return { envelope_seal_ms: sealMs, envelope_open_ms: openMs }
}

const ROWS: [string, string][] = [
  ['keypackage, make', 'keypackage_ms'],
  ['join from Welcome', 'join_welcome_ms'],
  ['self-update (path commit), build', 'self_update_build_ms'],
  ['self-update (path commit), process', 'self_update_process_ms'],
  ['add one without path, build', 'add_one_build_ms'],
  ['add ten without path, build', 'add_ten_build_ms'],
  ['add ten without path, process', 'add_ten_process_ms'],
  ['remove one, build', 'remove_one_build_ms'],
  ['remove one, process', 'remove_one_process_ms'],
  ['external commit, build', 'external_build_ms'],
  ['external commit, process', 'external_process_ms'],
  ['envelope 1 KiB, seal and sign', 'envelope_seal_ms'],
  ['envelope 1 KiB, open and verify', 'envelope_open_ms'],
  ['bytes: path commit', 'self_update_bytes'],
  ['bytes: add ten without path', 'add_ten_bytes'],
]

export const table = (results: [number, Result][]) => {
  const lines = [`${'ms or bytes at leaves'.padEnd(40)} ${results.map(([n]) => n).join(' / ')}`]
  for (const [label, key] of ROWS)
    lines.push(`${label.padEnd(40)} ${results.map(([, r]) => r[key] ?? '-').join(' / ')}`)
  return lines.join('\n')
}
