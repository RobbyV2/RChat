// Optimize the wasm-pack outputs in place with the pinned Binaryen. Pass individual
// files or run without arguments to rebuild all modules under apps/web/public/wasm.
import { $ } from 'bun'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { writeWasmOutput } from './wasm_js'

const root = resolve(import.meta.dir, '..')
export const OPT_FLAGS = ['-O3', '--strip-debug', '--strip-producers'] as const
export const SIZE_FLAGS = ['-Oz', '--strip-debug', '--strip-producers'] as const
// Shorten the indices of frequent calls and locals, then merge identical
// specializations after the inlining decisions for each module.
const COMPACT = [
  '--reorder-functions',
  '--reorder-locals',
  '--merge-similar-functions',
  '--duplicate-function-elimination',
  '--remove-unused-module-elements',
] as const
export const OPTIMIZED = {
  rchat_crypto_wasm: OPT_FLAGS,
  rchat_e2ee_wasm: OPT_FLAGS,
  rchat_p2p_wasm: [...OPT_FLAGS, ...COMPACT],
  rchat_picture_wasm: OPT_FLAGS,
  rchat_wasm: [...SIZE_FLAGS, ...COMPACT],
  rchat_automation_wasm: SIZE_FLAGS,
  rchat_media_strip_wasm: SIZE_FLAGS,
  rchat_network_wasm: SIZE_FLAGS,
} as const

// An individual rebuild must produce the same bytes as a full web build.
export const flagsFor = (file: string): readonly string[] => {
  const name = basename(file, '_bg.wasm')
  return Object.hasOwn(OPTIMIZED, name) ? OPTIMIZED[name as keyof typeof OPTIMIZED] : OPT_FLAGS
}

export const optimize = async (file: string, flags: readonly string[] = flagsFor(file)) => {
  const work = mkdtempSync(join(tmpdir(), 'wasm-opt-'))
  try {
    const out = join(work, 'out.wasm')
    await $`${join(root, 'node_modules', '.bin', 'wasm-opt')} ${flags} ${file} -o ${out}`
    await writeWasmOutput(file, readFileSync(out))
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const given = process.argv.slice(2)
  const jobs: [string, readonly string[]][] = given.length
    ? given.map(file => [file, flagsFor(file)])
    : Object.entries(OPTIMIZED).map(([name, flags]) => [
        join(root, 'apps', 'web', 'public', 'wasm', `${name}_bg.wasm`),
        flags,
      ])
  await Promise.all(
    jobs.map(async ([file, flags]) => {
      await optimize(file, flags)
      console.log(`optimized ${file}`)
    })
  )
}
