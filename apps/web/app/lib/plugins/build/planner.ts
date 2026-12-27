import { writePluginPackage } from '@rchat/plugin/package_writer'
import { readArchive } from '../../packages/archive'
import { readDocument } from '../../packages/value'
import { packageVersion } from '../../packages/version'
import { arr, exactObject, int, lit, obj, str, type Infer } from '../../schema'
import { digestHex } from '../../sha256'

const MiB = 1024 * 1024
export const MAX_RUST_SOURCE = 64 * MiB
const text = new TextEncoder()
const utf8 = new TextDecoder('utf-8', { fatal: true })
const ident = str({ max: 64 }).refine(v => /^[a-zA-Z_][a-zA-Z0-9_]*$/.test(v), 'a crate name')
const label = str({ max: 128 }).refine(v => /^[a-zA-Z0-9_][a-zA-Z0-9_.+-]*$/.test(v), 'a label')
const path = str({ min: 1, max: 512 }).refine(
  v => v.split('/').every(piece => /^[a-zA-Z0-9_.@+-]+$/.test(piece) && !piece.endsWith('.')),
  'a relative file name'
)
const profile = { optLevel: 's', panic: 'abort', codegenUnits: 1, strip: 'symbols' } as const
const crate = exactObject(
  obj({
    name: label,
    crateName: ident,
    version: str().refine(v => !!packageVersion(v), 'a version'),
    edition: str().refine(s => ['2015', '2018', '2021', '2024'].includes(s), 'a Rust edition'),
    src: path,
    manifestDir: str({ max: 512 }),
    crateType: str().refine(t => t === 'lib' || t === 'cdylib', 'a library'),
    license: str({ max: 128 })
      .refine(s => !s.includes('\0'), 'a license')
      .optional(),
    features: arr(label, { max: 128 }),
    deps: arr(exactObject(obj({ externName: ident, crate: int({ min: 0 }) })), { max: 128 }),
    // Only frozen output from the author's build is data. Never run build.rs or pass flags through.
    buildScript: exactObject(
      obj({
        outDir: path,
        cfgs: arr(
          str({ max: 128 }).refine(
            v => /^[a-zA-Z_][a-zA-Z0-9_]*(?:="[a-zA-Z0-9_.+-]+")?$/.test(v),
            'a cfg'
          ),
          { max: 128 }
        ),
        env: arr(
          arr(str({ max: 1024 }), { max: 2 }).refine(
            v =>
              v.length === 2 &&
              /^[A-Z][A-Z0-9_]*$/.test(v[0]) &&
              !/^(?:CARGO|RUST|LD_|LLVM|OUT_DIR|PATH|TMP|HOME|PWD|LANG|LC_)/.test(v[0]) &&
              !v[1].includes('\0'),
            'a frozen environment value'
          ),
          { max: 64 }
        ),
      })
    ).optional(),
  })
)
const plan = exactObject(
  obj({
    format: lit('rchat-build-v0'),
    toolchain: label,
    target: lit('wasm32-wasip1'),
    offline: lit(true),
    problems: arr(str(), { max: 0 }),
    profile: exactObject(
      obj({
        optLevel: lit(profile.optLevel),
        panic: lit(profile.panic),
        codegenUnits: lit(profile.codegenUnits),
        strip: lit(profile.strip),
        lto: lit('fat').optional(),
      })
    ),
    crates: arr(crate, { max: 300 }),
  })
)

// A single-file project uses the same archive, planner and compiler as a vendored project.
export function rustSourceArchive(source: string, toolchain: string) {
  if (source.length > 8 * MiB) throw new Error('Rust source is too large.')
  const body = text.encode(source)
  if (body.length > 8 * MiB) throw new Error('Rust source is too large.')
  const build = {
    format: 'rchat-build-v0',
    toolchain,
    target: 'wasm32-wasip1',
    profile,
    offline: true,
    problems: [],
    crates: [
      {
        name: 'plugin',
        crateName: 'plugin',
        version: '0.1.0',
        edition: '2024',
        src: 'src/lib.rs',
        manifestDir: '',
        crateType: 'cdylib',
        features: [],
        deps: [],
      },
    ],
  }
  return writePluginPackage([
    { name: 'rchat-build.json', body: text.encode(JSON.stringify(build)) },
    { name: 'src/lib.rs', body },
  ])
}

function command(
  c: Infer<typeof crate>,
  index: number,
  build: Infer<typeof plan>,
  files: Map<string, Uint8Array>
) {
  const top = index === build.crates.length - 1
  const dir = c.manifestDir
  const generated = c.buildScript?.outDir
  const src = files.get(c.src)
  if (
    (top
      ? c.crateType !== 'cdylib' || dir !== ''
      : c.crateType !== 'lib' || !/^vendor\/[a-zA-Z0-9_][a-zA-Z0-9_.+-]*$/.test(dir)) ||
    !c.src.startsWith(top ? 'src/' : dir + '/') ||
    !c.src.endsWith('.rs') ||
    c.src.endsWith('/build.rs') ||
    !src ||
    !utf8.decode(src).trim() ||
    (generated && !generated.startsWith('generated/')) ||
    c.deps.some(d => d.crate >= index) ||
    new Set(c.deps.map(d => d.externName)).size !== c.deps.length
  )
    throw new Error('Check the Rust source paths, vendored crates and dependency order.')
  const meta = digestHex(
    text.encode(
      `${c.name}@${c.version}|${[...c.features].sort().join(',')}|${build.target}|${c.crateType}`
    )
  ).slice(0, 16)
  const [major, minor, patch] = c.version.split(/[-.+]/)
  const args = [
    'rustc',
    '--crate-name',
    c.crateName,
    '--edition',
    c.edition,
    '/plugin/' + c.src,
    '--crate-type',
    c.crateType,
    '--target',
    build.target,
    '-C',
    'opt-level=s',
    '-C',
    'panic=abort',
    '-C',
    'codegen-units=1',
    '-C',
    'debuginfo=0',
    '-C',
    'metadata=' + meta,
    '-C',
    build.profile.lto ? (top ? 'lto=fat' : 'embed-bitcode=yes') : 'embed-bitcode=no',
    ...(top
      ? ['-C', 'strip=symbols', '-C', 'link-arg=--max-memory=67108864']
      : ['--cap-lints', 'allow']),
    ...c.features.flatMap(f => ['--cfg', `feature="${f}"`]),
    ...(c.buildScript?.cfgs ?? []).flatMap(cfg => ['--cfg', cfg]),
    '-L',
    'dependency=/out',
    ...c.deps.flatMap(d => [
      '--extern',
      `${d.externName}=/out/lib${build.crates[d.crate].crateName}.rlib`,
    ]),
    '--out-dir',
    '/out',
    '--remap-path-prefix=/plugin=/plugin',
    '--sysroot',
    '/sysroot',
  ]
  const env = [
    'CARGO_PKG_NAME=' + c.name,
    'CARGO_PKG_VERSION=' + c.version,
    'CARGO_PKG_VERSION_MAJOR=' + major,
    'CARGO_PKG_VERSION_MINOR=' + minor,
    'CARGO_PKG_VERSION_PATCH=' + patch,
    'CARGO_PKG_VERSION_PRE=' + packageVersion(c.version)!.pre.join('.'),
    'CARGO_CRATE_NAME=' + c.crateName,
    'CARGO_MANIFEST_DIR=/plugin' + (dir ? '/' + dir : ''),
    'CARGO_PKG_LICENSE=' + (c.license ?? ''),
    ...(generated ? ['OUT_DIR=/plugin/' + generated] : []),
    ...(c.buildScript?.env ?? []).map(([key, value]) => key + '=' + value),
  ]
  return {
    crate: c.name,
    args,
    env,
    dir,
    generated,
    output: top ? '/out/' + c.crateName + '.wasm' : '/out/lib' + c.crateName + '.rlib',
  }
}

export async function planRustBuild(archive: Uint8Array, toolchain: string, expectedHash?: string) {
  if (archive.byteLength > MAX_RUST_SOURCE) throw new Error('Rust source is too large.')
  const sourceHash = digestHex(archive)
  if (expectedHash !== undefined && expectedHash !== sourceHash)
    throw new Error('The Rust source differs from the selected archive.')
  const files = await readArchive(archive, {
    entries: 4096,
    packed: MAX_RUST_SOURCE,
    unpacked: MAX_RUST_SOURCE,
    maxFile: name =>
      name === 'rchat-build.json'
        ? MiB
        : /\.(?:wasm|rlib|rmeta|so|dylib|dll|a|o|exe|js|ts)$/i.test(name)
          ? null
          : 8 * MiB,
  })
  const raw = files.get('rchat-build.json')
  if (!raw) throw new Error('This source has no rchat-build.json build plan.')
  const parsed = plan.parse(readDocument(utf8.decode(raw), MiB))
  if (!parsed.ok || !parsed.value.crates.length)
    throw new Error('Choose an offline Rust plan without proc macros, native code or custom flags.')
  const build = parsed.value
  if (build.toolchain !== toolchain)
    throw new Error('This source needs toolchain ' + build.toolchain + '.')
  if (new Set(build.crates.map(c => c.crateName)).size !== build.crates.length)
    throw new Error('Repeated crate name in the Rust build plan.')
  const commands = build.crates.map((c, i) => command(c, i, build, files))
  return { commands, files, sourceHash }
}

export type RustPlan = Awaited<ReturnType<typeof planRustBuild>>
