// Converts the client's WebAssembly modules into JavaScript, for pages that cannot run
// WebAssembly: apps/web/public/wasm/<module>_js.js, with the same exports and no init step.
// Runs after wasm-pack (`bun run build:wasm`). The modules to convert are the arguments, or
// the builds in the cargo target directory: the release ones, or the dev ones with `--dev`.
import { $ } from 'bun'
import { createHash, randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'

const root = resolve(import.meta.dir, '..')
// The shared rules, loaded when the app starts, and the picture codec, loaded when a device
// makes a picture.
export const MODULES = ['rust_next_wasm', 'rchat_picture_wasm'] as const

const builtModules = async (profile: string) => {
  const meta = (await $`cargo metadata --format-version 1 --no-deps`.cwd(root).json()) as {
    target_directory: string
  }
  return MODULES.map(name =>
    join(meta.target_directory, 'wasm32-unknown-unknown', profile, `${name}.wasm`)
  )
}

const bin = (tool: string) => join(root, 'node_modules', '.bin', tool)

const hash = (content: string | Uint8Array) => createHash('sha256').update(content).digest('hex')

const convert = async (source: string, tools: string) => {
  const name = basename(source, '.wasm')
  const file = join(root, 'apps', 'web', 'public', 'wasm', `${name}_js.js`)
  const bytes = readFileSync(source)
  const stamp = `// RChat wasm-js ${hash(JSON.stringify([name, tools, hash(bytes)]))} `
  const target = Bun.file(file)
  if (await target.exists()) {
    const contents = await target.text()
    const line = contents.indexOf('\n')
    if (
      contents.startsWith(stamp) &&
      contents.slice(stamp.length, line) === hash(contents.slice(line + 1))
    ) {
      console.log(`up to date: ${file}`)
      return
    }
  }
  const work = mkdtempSync(join(tmpdir(), 'wasm-js-'))
  // Replace the complete output in one operation, even if another build is interrupted.
  const temporary = `${file}.${randomUUID()}.tmp`
  try {
    const input = join(work, 'source.wasm')
    writeFileSync(input, bytes)
    // Lower Rust's instructions, then validate the result with the MVP feature set. The
    // lowered module advertises its own features so bindgen uses a single table for wasm2js.
    const lowered = join(work, 'lowered.wasm')
    const lowering = [
      '--llvm-nontrapping-fptoint-lowering',
      '--llvm-memory-copy-fill-lowering',
      '--signext-lowering',
      '--strip-target-features',
    ]
    await $`${bin('wasm-opt')} ${lowering} ${input} -o ${lowered}`
    const portable = join(work, 'portable.wasm')
    await $`${bin('wasm-opt')} --mvp-features --enable-mutable-globals --emit-target-features ${lowered} -o ${portable}`
    await $`wasm-bindgen --target bundler --out-dir ${work} --out-name ${name} ${portable}`
    const converted = `${name}_bg.wasm.js`
    await $`${bin('wasm2js')} -O ${join(work, `${name}_bg.wasm`)} -o ${join(work, converted)}`
    const entry = join(work, `${name}.js`)
    writeFileSync(
      entry,
      readFileSync(entry, 'utf8').replaceAll(`./${name}_bg.wasm"`, `./${converted}"`)
    )
    // Bundle from the scratch directory so generated source comments use stable module paths.
    const js = join(work, 'fallback.js')
    await $`${process.execPath} build ${name + '.js'} --target=browser --format=esm --outfile ${js}`.cwd(
      work
    )
    // Converted memory grows into a new buffer and leaves the old one attached, so the glue's
    // cached views are renewed whenever the buffer is another one.
    const stale = (view: string) => `${view}.buffer !== wasm.memory.buffer`
    const bundled = readFileSync(js, 'utf8')
      .replace(/(cached\w+Memory0)\.byteLength === 0/g, (_, view: string) => stale(view))
      .replace(
        /(cachedDataViewMemory0)\.buffer\.detached === true \|\|[^{]*\) \{/g,
        (_, view: string) => `${stale(view)}) {`
      )
    if (
      !bundled.includes(stale('cachedUint8ArrayMemory0')) ||
      /\.detached|byteLength === 0/.test(bundled)
    )
      throw new Error('the glue caches memory views in a form this script does not know')
    const file = join(root, 'apps', 'web', 'public', 'wasm', `${name}_js.js`)
    await Bun.write(temporary, `${stamp}${hash(bundled)}\n${bundled}`)
    renameSync(temporary, file)
    console.log(`wrote ${file}`)
  } finally {
    rmSync(temporary, { force: true })
    rmSync(work, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  const dev = args.includes('--dev')
  const given = args.filter(arg => arg !== '--dev')
  const sources = given.length > 0 ? given : await builtModules(dev ? 'debug' : 'release')
  const tools = JSON.stringify([
    hash(readFileSync(import.meta.path)),
    Bun.revision,
    (await $`wasm-bindgen --version`.text()).trim(),
    hash(readFileSync(join(root, 'node_modules', 'binaryen', 'package.json'))),
  ])
  for (const source of sources) await convert(source, tools)
}
