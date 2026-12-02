// Optimizes the encryption module for speed with the pinned binaryen, in place. Runs after
// wasm-pack (`bun run build:wasm`), which leaves its modules as rustc wrote them. The modules
// to optimize are the arguments, or the one in apps/web/public/wasm.
import { $ } from 'bun'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { writeWasmOutput } from './wasm_js'

const root = resolve(import.meta.dir, '..')
export const OPTIMIZED = ['rchat_e2ee_wasm'] as const
export const OPT_FLAGS = ['-O3', '--strip-debug', '--strip-producers'] as const

export const optimize = async (file: string) => {
  const work = mkdtempSync(join(tmpdir(), 'wasm-opt-'))
  try {
    const out = join(work, 'out.wasm')
    await $`${join(root, 'node_modules', '.bin', 'wasm-opt')} ${OPT_FLAGS} ${file} -o ${out}`
    await writeWasmOutput(file, readFileSync(out))
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const given = process.argv.slice(2)
  const files = given.length
    ? given
    : OPTIMIZED.map(name => join(root, 'apps', 'web', 'public', 'wasm', `${name}_bg.wasm`))
  for (const file of files) {
    await optimize(file)
    console.log(`optimized ${file}`)
  }
}
