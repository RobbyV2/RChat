// Stage the web bindings together so every crate keeps its usual package metadata.
import { $ } from 'bun'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { writeWasmOutput } from './wasm_js'

export async function buildDevBindings(root: string, output: string) {
  const work = mkdtempSync(join(tmpdir(), 'rchat-web-bindings-'))
  try {
    // wasm-pack includes additional license files and existing snippets in its package manifest.
    mkdirSync(output, { recursive: true })
    for await (const file of new Bun.Glob('LICENSE*').scan({ cwd: output })) {
      copyFileSync(join(output, file), join(work, file))
    }
    if (existsSync(join(output, 'snippets'))) mkdirSync(join(work, 'snippets'))
    for (const crate of [
      'crates/wasm',
      'crates/picture-wasm',
      'crates/media-strip-wasm',
      'crates/network-wasm',
      'crates/automation-wasm',
      'crates/crypto-wasm',
      'crates/e2ee-wasm',
      'crates/p2p-wasm',
    ]) {
      await $`wasm-pack build ${crate} --mode no-install --target web --out-dir ${work} --dev`.cwd(
        root
      )
    }
    for await (const path of new Bun.Glob('**/*').scan({ cwd: work, dot: true })) {
      const source = readFileSync(join(work, path))
      const file = join(output, path)
      if ((await Bun.file(file).exists()) && source.equals(readFileSync(file))) continue
      mkdirSync(dirname(file), { recursive: true })
      await writeWasmOutput(file, source)
    }
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, '..')
  const output = join(root, 'apps/web/public/wasm')
  await buildDevBindings(root, output)
  console.log(`Web bindings ready in ${output}`)
}
