// Optimizes the wasm modules with the pinned binaryen, in place: the crypto, encryption and P2P
// modules and the picture codec for speed, the rules modules and the photo details reader for
// size. Runs after wasm-pack (`bun run
// build:wasm`), which leaves its modules as rustc wrote them. The modules to optimize are the
// arguments (for speed), or the ones in apps/web/public/wasm.
import { $ } from 'bun'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { writeWasmOutput } from './wasm_js'

const root = resolve(import.meta.dir, '..')
export const OPT_FLAGS = ['-O3', '--strip-debug', '--strip-producers'] as const
export const SIZE_FLAGS = ['-Oz', '--strip-debug', '--strip-producers'] as const
export const OPTIMIZED = {
  rchat_crypto_wasm: OPT_FLAGS,
  rchat_e2ee_wasm: OPT_FLAGS,
  rchat_p2p_wasm: OPT_FLAGS,
  rchat_picture_wasm: OPT_FLAGS,
  rchat_wasm: SIZE_FLAGS,
  rchat_automation_wasm: SIZE_FLAGS,
  rchat_media_strip_wasm: SIZE_FLAGS,
} as const

export const optimize = async (file: string, flags: readonly string[] = OPT_FLAGS) => {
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
    ? given.map(file => [file, OPT_FLAGS])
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
