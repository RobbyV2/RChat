// Runs a build command only when its inputs or outputs changed since the last successful run.
//
//   bun scripts/build_stamp.ts <name> [--in <path>]... [--file <path>]... [--env <NAME or PREFIX*>]...
//     [--tool <command>]... [--out <path>]... -- <shell command>
//   bun scripts/build_stamp.ts <shared build>
//
// --in paths are read through git: tracked and untracked files that git does not ignore, by content.
// --file paths are hashed directly, for ignored inputs (built wasm, .env files). --env names settings
// that change the result. --tool commands print the version of a compiler the build uses; they run
// without a shell. --out paths must exist and still be the ones the last run wrote (so another
// build that overwrote them causes a rebuild). RCHAT_REBUILD=1 always builds. The stamp is kept under
// CARGO_TARGET_DIR (or target/) in rchat-stamps/.
//
// A shared build is one of BUILDS, named alone: the just recipes, package.json and the CI workflows
// run the same definition. --cache before the double dash builds nothing: it prints the hash of the
// build's inputs, then one line for each path a cache keeps (the outputs and the stamp file). The
// stamp is still checked after a cache restores them.
import { spawnSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { isAbsolute, join, relative, resolve } from 'node:path'

// Callers run from the repository root (the just recipes and package.json scripts both do).
const ROOT = process.cwd()

export interface StampArgs {
  name: string
  inputs: string[]
  files: string[]
  env: string[]
  tools: string[]
  outputs: string[]
  command: string
}

// The crates, and the files outside them that their sources include.
const WASM_IN = [
  'crates',
  'proto',
  'apps/server/src/ws/tests/wire_vectors.json',
  'assets/*_cases.json',
  'assets/avatar_images.json',
  'assets/p2p',
  'assets/p2p_limits.json',
  'assets/cli',
  'assets/openapi.json',
  'assets/e2ee',
  'assets/profile_fields.json',
  'apps/web/app/lib/__tests__/fixtures/profanity.json',
  'Cargo.toml',
  'Cargo.lock',
  'package.json',
  'bun.lock',
  'scripts/wasm_opt.ts',
  'scripts/wasm_js.ts',
  'scripts/wasm_dev.ts',
  'scripts/wasm_sw.ts',
  'apps/web/app/lib/capabilities.ts',
]

export const BUILDS: Record<string, Omit<StampArgs, 'name'>> = {
  wasm: {
    inputs: WASM_IN,
    files: [],
    env: [],
    tools: ['rustc -V'],
    outputs: ['apps/web/public/wasm'],
    command: 'bun run build:wasm',
  },
  'wasm-dev': {
    inputs: WASM_IN,
    files: [],
    env: [],
    tools: ['rustc -V'],
    outputs: ['apps/web/public/wasm'],
    command: 'bun scripts/wasm_dev.ts && bun scripts/wasm_js.ts --dev && bun scripts/wasm_sw.ts',
  },
  // The site compiles the app's shared components and reads its theme and the registries in assets.
  docs: {
    inputs: [
      'docs',
      'apps/web/app',
      'apps/web/package.json',
      'apps/web/tsconfig.json',
      'assets',
      'package.json',
      'bun.lock',
    ],
    files: [],
    env: ['PUBLIC_URL'],
    tools: [],
    outputs: ['docs/dist'],
    command: 'bun run build:docs',
  },
  // The web client the desktop and mobile apps carry, with its wasm modules and its docs.
  tauri: {
    inputs: [
      'crates',
      'apps/web',
      'docs',
      'assets',
      'Cargo.toml',
      'Cargo.lock',
      'package.json',
      'bun.lock',
      'scripts',
    ],
    files: ['.env', '.env.local'],
    env: ['NEXT_PUBLIC_*', 'PUBLIC_URL', 'DOCS_BUILD'],
    tools: [],
    outputs: ['apps/web/out', 'apps/web/public/wasm'],
    command:
      'bun scripts/build_stamp.ts wasm && bun run build:desktop && bun scripts/bundle_docs.ts',
  },
}

const USAGE =
  'usage: build_stamp.ts <name> [options] -- <command>, or build_stamp.ts <shared build>'

export const parseArgs = (argv: string[]): StampArgs => {
  const split = argv.indexOf('--')
  if (split < 0 && argv.length === 1 && Object.hasOwn(BUILDS, argv[0]))
    return { name: argv[0], ...BUILDS[argv[0]] }
  if (split < 1 || split === argv.length - 1) throw new Error(USAGE)
  const [name, ...opts] = argv.slice(0, split)
  const out: StampArgs = {
    name,
    inputs: [],
    files: [],
    env: [],
    tools: [],
    outputs: [],
    command: argv.slice(split + 1).join(' '),
  }
  const lists: Record<string, string[]> = {
    '--in': out.inputs,
    '--file': out.files,
    '--env': out.env,
    '--tool': out.tools,
    '--out': out.outputs,
  }
  let into: string[] | null = null
  for (const opt of opts) {
    if (opt in lists) into = lists[opt]
    else if (into) into.push(opt)
    else throw new Error(`unexpected argument ${opt}`)
  }
  if (!/^[a-z0-9-]+$/.test(name)) throw new Error(`bad stamp name ${name}`)
  return out
}

const git = (args: string[], input?: string) => {
  const r = spawnSync('git', args, { cwd: ROOT, input, encoding: 'utf8', maxBuffer: 256 << 20 })
  if (r.status !== 0) throw new Error(`git ${args[0]} failed: ${r.stderr}`)
  return r.stdout
}

const lines = (s: string) => s.split('\0').filter(Boolean)

const walk = (path: string, each: (file: string) => void) => {
  if (!existsSync(path)) return
  if (statSync(path).isDirectory()) {
    for (const entry of readdirSync(path).sort()) walk(join(path, entry), each)
  } else each(path)
}

// The content of every input, as one hash.
export const inputHash = (a: StampArgs): string => {
  const h = new Bun.CryptoHasher('sha256')
  h.update(`rchat-build-stamp1\0${a.command}\0`)
  if (a.inputs.length) {
    // Index blobs for unchanged tracked files; worktree content for changed and untracked ones.
    h.update(git(['ls-files', '-s', '-z', '--', ...a.inputs]))
    const changed = [
      ...lines(git(['diff', '--name-only', '-z', '--', ...a.inputs])),
      ...lines(git(['ls-files', '--others', '--exclude-standard', '-z', '--', ...a.inputs])),
    ]
      .filter(f => existsSync(join(ROOT, f)))
      .sort()
    if (changed.length) {
      h.update(changed.join('\0'))
      h.update(git(['hash-object', '--no-filters', '--stdin-paths'], changed.join('\n') + '\n'))
    }
  }
  for (const file of a.files)
    walk(resolve(ROOT, file), path => {
      h.update(`${relative(ROOT, path)}\0`)
      h.update(readFileSync(path))
    })
  const names = Object.keys(process.env).sort()
  for (const pattern of a.env) {
    const wanted = pattern.endsWith('*')
      ? names.filter(n => n.startsWith(pattern.slice(0, -1)))
      : names.filter(n => n === pattern)
    for (const n of wanted) h.update(`${n}=${process.env[n]}\0`)
  }
  for (const tool of a.tools) {
    const [program, ...args] = tool.split(' ')
    const r = spawnSync(program, args, { cwd: ROOT, encoding: 'utf8' })
    h.update(`${tool}\0${r.status}\0${r.stdout ?? ''}\0`)
  }
  return h.digest('hex')
}

// What the outputs are now: normalized paths, sizes and contents, or null when one is missing.
export const outputMark = (a: StampArgs): string | null => {
  const h = new Bun.CryptoHasher('sha256')
  for (const out of a.outputs) {
    const path = resolve(ROOT, out)
    if (!existsSync(path)) return null
    walk(path, file => {
      const s = statSync(file)
      h.update(`${relative(ROOT, file).replaceAll('\\', '/')}\0${s.size}\0`)
      h.update(readFileSync(file))
    })
  }
  return h.digest('hex')
}

const stampDir = () => join(process.env.CARGO_TARGET_DIR || join(ROOT, 'target'), 'rchat-stamps')

const stampPath = (a: StampArgs) => join(stampDir(), `${a.name}.json`)

// What a cache keeps so that a later run of the same inputs finds the build up to date.
export const cacheEntry = (a: StampArgs): { key: string; paths: string[] } => ({
  key: inputHash(a),
  paths: [...a.outputs.map(out => resolve(ROOT, out)), stampPath(a)].map(path => {
    const inside = relative(ROOT, path)
    return inside.startsWith('..') || isAbsolute(inside) ? path : inside
  }),
})

const read = (file: string): { inputs: string; outputs: string } | null => {
  try {
    const v = JSON.parse(readFileSync(file, 'utf8')) as unknown
    if (v && typeof v === 'object' && 'inputs' in v && 'outputs' in v) {
      const { inputs, outputs } = v as Record<string, unknown>
      if (typeof inputs === 'string' && typeof outputs === 'string') return { inputs, outputs }
    }
  } catch {
    return null
  }
  return null
}

export const upToDate = (a: StampArgs, stampFile: string, inputs: string): boolean => {
  if (process.env.RCHAT_REBUILD === '1') return false
  const last = read(stampFile)
  return last !== null && last.inputs === inputs && last.outputs === outputMark(a)
}

if (import.meta.main) {
  const argv = process.argv.slice(2)
  const split = argv.indexOf('--')
  const cache = argv.slice(0, split < 0 ? argv.length : split).indexOf('--cache')
  const a = parseArgs(argv.filter((_, i) => i !== cache))
  if (cache >= 0) {
    const entry = cacheEntry(a)
    console.log([entry.key, ...entry.paths].join('\n'))
    process.exit(0)
  }
  const dir = stampDir()
  const file = stampPath(a)
  const inputs = inputHash(a)
  if (upToDate(a, file, inputs)) {
    console.log(
      `${a.name}: up to date, nothing changed since the last build (RCHAT_REBUILD=1 rebuilds)`
    )
    process.exit(0)
  }
  rmSync(file, { force: true })
  // bash where it exists (Linux, macOS, Git Bash on Windows); Bun's own shell otherwise.
  const status = Bun.which('bash')
    ? (spawnSync('bash', ['-c', a.command], { cwd: ROOT, stdio: 'inherit' }).status ?? 1)
    : (await Bun.$`${{ raw: a.command }}`.cwd(ROOT).nothrow()).exitCode
  if (status !== 0) process.exit(status)
  const outputs = outputMark(a)
  if (outputs === null) {
    console.error(`${a.name}: the build finished but an expected output is missing`)
    process.exit(1)
  }
  mkdirSync(dir, { recursive: true })
  writeFileSync(file, JSON.stringify({ inputs: inputHash(a), outputs }) + '\n')
}
