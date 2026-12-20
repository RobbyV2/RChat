// The crypto module's timings in bun: each operation in the WebAssembly and JavaScript builds,
// and the wire checks for the same signed events individually and in the Rust room engine.
// Run after `bun run build:wasm`: bun scripts/load/crypto/bench.ts [batch size] [--json <file>]
import { writeFileSync } from 'node:fs'
import {
  loaded,
  ready,
  roles,
  unload,
  type CryptoModule,
} from '../../../apps/web/app/lib/crypto/load'
import { SUITE } from '../../../apps/web/app/lib/crypto/suite'
import { cryptoJs, cryptoWasm } from '../../../apps/web/app/lib/__tests__/helpers/crypto'
import { ensureP2pCore } from '../../../apps/web/app/lib/__tests__/helpers/p2p_core'
import { ensurePerms } from '../../../apps/web/app/lib/__tests__/helpers/perms'
import { ServerWorld } from '../../../apps/web/app/lib/__tests__/p2p_server_world'
import { RULES_VERSION } from '../../../apps/web/app/lib/p2p/acl/rules'
import { buildEvent2, validate2 } from '../../../apps/web/app/lib/p2p/event_v2'
import { LocalHost } from '../../../apps/web/app/lib/p2p/resolve_host'
import { load } from '../lib'

const args = process.argv.slice(2)
const json = args.includes('--json') ? args[args.indexOf('--json') + 1] : null
const size = Number(args.find(a => /^\d+$/.test(a)) ?? 1000)

// Mean milliseconds of `fn` over enough runs to take about `ms`.
const time = (fn: () => unknown, ms = 400) => {
  fn()
  let n = 0
  const start = performance.now()
  while (performance.now() - start < ms) {
    fn()
    n++
  }
  return (performance.now() - start) / n
}

const ops = (mod: CryptoModule) => {
  const msg = new Uint8Array(200).fill(7)
  const ed = new mod.Signer(SUITE.c1, new Uint8Array(32).fill(1))
  const ek = ed.publicKey()
  const edSig = ed.sign(msg)
  const seed = new Uint8Array(32).fill(3)
  const signer = new mod.Signer(SUITE.h1, seed)
  const hk = signer.publicKey()
  const hs = signer.sign(msg)
  const kem = new mod.Decapsulator(SUITE.h1, seed)
  const kp = kem.publicKey()
  const sent = mod.encapsulate(kp)
  const sealed = mod.hpkeSeal(kp, msg, msg, msg)
  if (mod.verifyCofactored(ek, msg, edSig) || mod.verify(hk, msg, hs))
    throw new Error('The crypto module rejected its own signature')
  const out = {
    'ed25519 verify': time(() => mod.verifyCofactored(ek, msg, edSig)),
    'h1 verify': time(() => mod.verify(hk, msg, hs)),
    'h1 sign': time(() => signer.sign(msg)),
    'x-wing encapsulate': time(() => mod.encapsulate(kp)),
    'x-wing decapsulate': time(() => kem.decapsulate(sent.subarray(32))),
    'hpke seal 200 B': time(() => mod.hpkeSeal(kp, msg, msg, msg)),
    'hpke open 200 B': time(() => kem.hpkeOpen(msg, msg, sealed)),
  }
  ed.free()
  signer.free()
  kem.free()
  return out
}

const results: Record<string, Record<string, number>> = {}
for (const [name, build] of [
  ['wasm', cryptoWasm],
  ['js', cryptoJs],
] as const) {
  if (loaded()) unload()
  await ready(build)
  results[name] = ops(roles())
  console.error(`${name} done, ${load()}`)
}

// A P2P batch: a fifth control events (Ed25519 and hybrid), the rest messages (Ed25519).
if (loaded()) unload()
await ready(cryptoWasm)
await Promise.all([ensurePerms(), ensureP2pCore()])
const room = ServerWorld.create('owner', { rules: RULES_VERSION })
const ch = room.channel('owner')
const author = room.who('owner')
const wires = Array.from({ length: size }, (_, i) => {
  const control = i % 5 === 0
  return buildEvent2(
    author,
    room.srv,
    control ? 'mark' : 'msg',
    control ? 'a' : 'c',
    control ? {} : { ch, body: 'hello' },
    { seq: i + 2, ap: [room.srv] },
    room.now + i,
    RULES_VERSION
  ).wire
})
const host = new LocalHost()
await host.load(room.srv, room.acl, room.contents)
const oneByOne = () => wires.map(w => validate2(w, room.srv, RULES_VERSION))
const together = () => host.check(room.srv, wires)
oneByOne()
await together()
const start = performance.now()
const want = oneByOne()
const middle = performance.now()
const got = await together()
const batch = { individual: middle - start, room: performance.now() - middle }
if (!got || got.length !== size || want.some((v, i) => !v.ok || !got[i].ok || got[i].id !== v.id))
  throw new Error('The room and individual checks must accept the same signed events')
host.drop(room.srv)
const signatures = size + wires.filter(w => w.isig).length
console.log(`bun ${Bun.version}, ${load()}`)
for (const [name, r] of Object.entries(results)) {
  console.log(`\n${name}`)
  for (const [op, ms] of Object.entries(r))
    console.log(`  ${op.padEnd(22)} ${(ms * 1000).toFixed(0)} us`)
}
console.log(`\nbatch of ${size} events (${signatures} signatures)`)
for (const [k, ms] of Object.entries(batch)) console.log(`  ${k.padEnd(10)} ${ms.toFixed(0)} ms`)
if (json)
  writeFileSync(json, JSON.stringify({ runtime: `bun ${Bun.version}`, results, batch, size }))
