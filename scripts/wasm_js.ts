// Converts the client's WebAssembly modules into JavaScript, for pages that cannot run
// WebAssembly: apps/web/public/wasm/<module>_js.js, with the same exports and no init step.
// Runs after wasm-pack (`bun run build:wasm`). The modules to convert are the arguments, or
// the builds in the cargo target directory: the release ones, or the dev ones with `--dev`.
import { $ } from 'bun'
import { createHash, randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'

const root = resolve(import.meta.dir, '..')
// The shared rules, loaded when the app starts; the picture codec, loaded when a device makes a
// picture; the photo details reader, loaded when a device sends a file; and the onboarding and
// automation rules and the crypto roles, loaded when a device first needs them.
export const MODULES = [
  'rchat_wasm',
  'rchat_picture_wasm',
  'rchat_media_strip_wasm',
  'rchat_automation_wasm',
  'rchat_crypto_wasm',
] as const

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

const verifiedContents = async (file: string, stamp: string) => {
  const target = Bun.file(file)
  if (!(await target.exists())) return
  const contents = await target.text()
  if (!contents.startsWith(stamp)) return
  const line = contents.indexOf('\n')
  if (contents.slice(stamp.length, line) === hash(contents.slice(line + 1))) return contents
}

export const writeWasmOutput = async (file: string, contents: string | Uint8Array) => {
  const temporary = `${file}.${randomUUID()}.tmp`
  try {
    await Bun.write(temporary, contents)
    renameSync(temporary, file)
  } finally {
    rmSync(temporary, { force: true })
  }
}

export const reuseFallback = async (file: string, cache: string | undefined, stamp: string) => {
  if (await verifiedContents(file, stamp)) {
    console.log(`up to date: ${file}`)
    return true
  }
  if (!cache) return false
  const contents = await verifiedContents(cache, stamp)
  if (!contents) return false
  await writeWasmOutput(file, contents)
  console.log(`restored ${file}`)
  return true
}

const convert = async (source: string, tools: string, cacheProfile: boolean) => {
  const name = basename(source, '.wasm')
  const output = `${name}_js.js`
  const file = join(root, 'apps', 'web', 'public', 'wasm', output)
  const bytes = readFileSync(source)
  const stamp = `// RChat wasm-js ${hash(JSON.stringify([name, tools, hash(bytes)]))} `
  // Each Cargo profile holds its latest converted module when the public copy changes.
  const cache = cacheProfile ? join(dirname(source), output) : undefined
  if (await reuseFallback(file, cache, stamp)) return
  const work = mkdtempSync(join(tmpdir(), 'wasm-js-'))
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
    // Converted memory grows into a new buffer and leaves the old one attached, so the glue's
    // cached views must be fixed before the bundler shortens their names.
    const glue = join(work, `${name}_bg.js`)
    const stale = (view: string) => `${view}.buffer !== wasm.memory.buffer`
    const fixed = readFileSync(glue, 'utf8')
      .replace(/(cached\w+Memory0)\.byteLength === 0/g, (_, view: string) => stale(view))
      .replace(
        /(cachedDataViewMemory0)\.buffer\.detached === true \|\|[^{]*\) \{/g,
        (_, view: string) => `${stale(view)}) {`
      )
    if (
      !fixed.includes(stale('cachedUint8ArrayMemory0')) ||
      /\.detached|byteLength === 0/.test(fixed)
    )
      throw new Error('the glue caches memory views in a form this script does not know')
    writeFileSync(glue, fixed)
    const js = join(work, 'fallback.js')
    await $`${process.execPath} build ${name + '.js'} --target=browser --format=esm --minify-whitespace --minify-identifiers --outfile ${js}`.cwd(
      work
    )
    const bundled = readFileSync(js, 'utf8')
    const contents = `${stamp}${hash(bundled)}\n${bundled}`
    if (cache) await writeWasmOutput(cache, contents)
    await writeWasmOutput(file, contents)
    console.log(`wrote ${file}`)
  } finally {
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
  await Promise.all(sources.map(source => convert(source, tools, given.length === 0)))
}
