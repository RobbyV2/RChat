// The crypto module's timings in bun: each operation in the WebAssembly and JavaScript builds,
// and the signature checks of a P2P batch here and across the verify pool with 1 to 4 workers.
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
import {
  hybridSign,
  newKeyPair,
  runSigJob,
  sign,
  type SigJob,
} from '../../../apps/web/app/lib/p2p/keys'
import { verifyPool, type VerifyWorker } from '../../../apps/web/app/lib/p2p/verify_pool'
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
  const ed = newKeyPair()
  const edSig = sign(ed.sk, msg)
  const seed = new Uint8Array(32).fill(3)
  const signer = new mod.Signer(SUITE.h1, seed)
  const hk = signer.publicKey()
  const hs = signer.sign(msg)
  const kem = new mod.Decapsulator(SUITE.h1, seed)
  const kp = kem.publicKey()
  const sent = mod.encapsulate(kp)
  const sealed = mod.hpkeSeal(kp, msg, msg, msg)
  const out = {
    'ed25519 verify': time(() => runSigJob({ kind: 'ed25519', key: ed.pk, msg, sig: edSig })),
    'h1 verify': time(() => runSigJob({ kind: 'h1', key: hk, msg, sig: hs })),
    'h1 sign': time(() => signer.sign(msg)),
    'x-wing encapsulate': time(() => mod.encapsulate(kp)),
    'x-wing decapsulate': time(() => kem.decapsulate(sent.subarray(32))),
    'hpke seal 200 B': time(() => mod.hpkeSeal(kp, msg, msg, msg)),
    'hpke open 200 B': time(() => kem.hpkeOpen(msg, msg, sealed)),
  }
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
const jobs: SigJob[] = []
const ed = newKeyPair()
const seed = new Uint8Array(32).fill(5)
const signer = new (roles().Signer)(SUITE.h1, seed)
const hk = signer.publicKey()
for (let i = 0; i < size; i++) {
  const msg = new Uint8Array(64).fill(i % 251)
  jobs.push({ kind: 'ed25519', key: ed.pk, msg, sig: sign(ed.sk, msg) })
  if (i % 5 === 0) jobs.push({ kind: 'h1', key: hk, msg, sig: hybridSign(seed, msg) })
}
signer.free()
const batch: Record<string, number> = {}
const want = jobs.map(runSigJob)
const t0 = performance.now()
jobs.map(runSigJob)
batch.here = performance.now() - t0
for (const n of [1, 2, 3, 4]) {
  const pool = verifyPool(
    () => new Worker(new URL('./verify_worker.ts', import.meta.url)) as unknown as VerifyWorker,
    n + 1
  )
  // The first batch starts the workers and loads the module in each.
  await pool.verify(jobs)
  const t = performance.now()
  const got = await pool.verify(jobs)
  batch[`${n} worker${n > 1 ? 's' : ''}`] = performance.now() - t
  if (got.some((ok, i) => ok !== want[i])) throw new Error('the pool disagrees')
  pool.end()
}
console.log(`bun ${Bun.version}, ${load()}`)
for (const [name, r] of Object.entries(results)) {
  console.log(`\n${name}`)
  for (const [op, ms] of Object.entries(r))
    console.log(`  ${op.padEnd(22)} ${(ms * 1000).toFixed(0)} us`)
}
console.log(`\nbatch of ${size} events (${jobs.length} signatures)`)
for (const [k, ms] of Object.entries(batch)) console.log(`  ${k.padEnd(10)} ${ms.toFixed(0)} ms`)
if (json)
  writeFileSync(json, JSON.stringify({ runtime: `bun ${Bun.version}`, results, batch, size }))
