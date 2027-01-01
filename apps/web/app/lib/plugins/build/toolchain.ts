import { readStart } from '../../api/read_start'
import { readDocument } from '../../packages/value'
import { arr, int, lit, obj, str, type Infer } from '../../schema'
import { digestHex, validSha256 } from '../../sha256'
import { inspectWasmLimits } from '../wasm'
import { unpackSysroot } from '../../../../public/plugin-rust/sysroot.js'
import lock from '../toolchain.lock.json'

const MiB = 1024 * 1024
const sha256 = str().refine(validSha256, 'a SHA-256 digest')
const artifact = obj({
  url: str(),
  encoding: lit('gzip'),
  bytes: int({ min: 1, max: 128 * MiB }),
  sha256,
  gzBytes: int({ min: 1, max: 64 * MiB }),
  gzSha256: sha256,
})
const manifest = obj({
  id: str({ max: 128 }).refine(v => /^[a-zA-Z0-9_][a-zA-Z0-9_.+-]*$/.test(v), 'a toolchain id'),
  host: lit('wasm32-wasip1-threads'),
  targets: arr(str(), { max: 8 }).refine(
    list => list.includes('wasm32-wasip1'),
    'the plugin target'
  ),
  artifacts: obj({ rustc: artifact, sysroot: artifact }),
})
type Pin = { id: string; sha256: string; reproducible: boolean }
const accepted: readonly Pin[] = lock.toolchains
export const hasRustToolchain = accepted.length > 0
export const rustFiles = ['manifest.json', 'rustc.wasm.gz', 'sysroot.tar.gz'] as const

export function readToolchainManifest(raw: Uint8Array, developerPin?: string) {
  if (raw.length > 65536) throw new Error('Toolchain manifest is too large.')
  const pin = digestHex(raw)
  const entry = accepted.find(item => item.sha256 === pin)
  if (developerPin !== undefined && pin !== developerPin)
    throw new Error('Toolchain manifest hash differs.')
  if (!entry && developerPin === undefined)
    throw new Error('No accepted Rust toolchain is available in this release.')
  const parsed = manifest.parse(
    readDocument(new TextDecoder('utf-8', { fatal: true }).decode(raw), 65536)
  )
  if (
    !parsed.ok ||
    (entry && entry.id !== parsed.value.id) ||
    parsed.value.artifacts.rustc.url !== rustFiles[1] ||
    parsed.value.artifacts.sysroot.url !== rustFiles[2]
  )
    throw new Error('Invalid Rust toolchain manifest.')
  return { ...parsed.value, pin, developer: !entry, reproducible: entry?.reproducible === true }
}

const hash = async (bytes: Uint8Array<ArrayBuffer>) =>
  Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), b =>
    b.toString(16).padStart(2, '0')
  ).join('')

async function unpack(file: File | undefined, info: Infer<typeof artifact>, signal: AbortSignal) {
  signal.throwIfAborted()
  if (!file || file.size !== info.gzBytes)
    throw new Error('Missing or incorrect size for ' + info.url + '.')
  // Read exactly once. A file may be changed on disk between selection and installation.
  const packed = new Uint8Array(await file.arrayBuffer())
  if ((await hash(packed)) !== info.gzSha256)
    throw new Error('Compressed toolchain hash differs for ' + info.url + '.')
  signal.throwIfAborted()
  const stream = new Blob([packed])
    .stream()
    .pipeThrough(new DecompressionStream('gzip'), { signal })
  const { bytes, cut } = await readStart(stream, info.bytes)
  if (cut || bytes.length !== info.bytes || (await hash(bytes)) !== info.sha256)
    throw new Error('Unpacked toolchain hash differs for ' + info.url + '.')
  return bytes
}

export interface RustToolchain {
  readonly id: string
  readonly pin: string
  readonly developer: boolean
  readonly reproducible: boolean
  readonly initial: number
  readonly rustc: Blob
  readonly sysroot: Blob
}
const verified = new WeakMap<RustToolchain, Blob>()
export const verifiedToolchain = (toolchain: RustToolchain) => verified.has(toolchain)

async function verifyToolchain(
  raw: Uint8Array<ArrayBuffer>,
  developerPin: string | undefined,
  signal: AbortSignal,
  readArtifact: (info: Infer<typeof artifact>) => Promise<Uint8Array<ArrayBuffer>>,
  progress?: (label: string) => void
) {
  const { id, pin, developer, reproducible, artifacts } = readToolchainManifest(raw, developerPin)
  progress?.('Verifying the Rust compiler…')
  const compiler = await readArtifact(artifacts.rustc)
  signal.throwIfAborted()
  const initial = inspectWasmLimits(compiler, 'compiler')
  const rustc = new Blob([compiler])
  progress?.('Verifying the Rust standard library…')
  const root = await readArtifact(artifacts.sysroot)
  signal.throwIfAborted()
  unpackSysroot(root)
  const result = Object.freeze({
    id,
    pin,
    developer,
    reproducible,
    initial,
    rustc,
    sysroot: new Blob([root]),
  })
  verified.set(result, new Blob([raw]))
  return result
}

// Local file selection is the only input. Neither source nor toolchain metadata
// can cause a fetch. A developer must supply an independent pin for every session.
export async function loadRustToolchain(
  files: readonly File[],
  developerPin?: string,
  signal = new AbortController().signal,
  progress?: (label: string) => void
): Promise<RustToolchain> {
  signal.throwIfAborted()
  if (files.length !== 3) throw new Error('Choose exactly three Rust toolchain files.')
  const byName = new Map(files.map(file => [file.name, file]))
  const raw = byName.get(rustFiles[0])
  if (byName.size !== 3 || !raw || raw.size > 65536)
    throw new Error('Select manifest.json, rustc.wasm.gz and sysroot.tar.gz together.')
  const manifestBytes = new Uint8Array(await raw.arrayBuffer())
  return verifyToolchain(
    manifestBytes,
    developerPin,
    signal,
    info => unpack(byName.get(info.url), info, signal),
    progress
  )
}

// A single slot per origin. The marker is written last, never used as authority,
// and removed with only our own directory on eviction or uninstall.
const slot = 'rchat-plugin-rust-v1'
const read = async (dir: FileSystemDirectoryHandle, name: string) =>
  (await dir.getFileHandle(name)).getFile()
const remove = async (root: FileSystemDirectoryHandle) => {
  try {
    await root.removeEntry(slot, { recursive: true })
  } catch (error) {
    if (!(error instanceof DOMException && error.name === 'NotFoundError')) throw error
  }
}
export async function uninstallRustToolchain() {
  return navigator.locks.request(slot, async () => remove(await navigator.storage.getDirectory()))
}

async function installed(root: FileSystemDirectoryHandle) {
  try {
    const dir = await root.getDirectoryHandle(slot)
    const files = await Promise.all(
      ['manifest.json', 'rustc.wasm', 'sysroot.tar'].map(name => read(dir, name))
    )
    return files.reduce((n, file) => n + file.size, 0)
  } catch (error) {
    if (!(error instanceof DOMException && error.name === 'NotFoundError')) throw error
    return null
  }
}

export const installedRustBytes = async () => {
  try {
    return await installed(await navigator.storage.getDirectory())
  } catch {
    return null
  }
}

export async function installRustToolchain(toolchain: RustToolchain, signal: AbortSignal) {
  const marker = verified.get(toolchain)
  if (!marker) throw new Error('Choose a verified Rust toolchain.')
  await navigator.locks.request(slot, { signal }, async () => {
    const root = await navigator.storage.getDirectory()
    const { quota, usage } = await navigator.storage.estimate()
    if (
      quota !== undefined &&
      usage !== undefined &&
      quota - usage < toolchain.rustc.size + toolchain.sysroot.size + marker.size
    )
      throw new Error('Free more browser storage to install the Rust toolchain.')
    if ((await installed(root)) !== null)
      throw new Error('Remove the installed toolchain before replacing it.')
    signal.throwIfAborted()
    await remove(root)
    const dir = await root.getDirectoryHandle(slot, { create: true })
    try {
      for (const [name, body] of [
        ['rustc.wasm', toolchain.rustc],
        ['sysroot.tar', toolchain.sysroot],
        ['manifest.json', marker],
      ] as const) {
        signal.throwIfAborted()
        const output = await (await dir.getFileHandle(name, { create: true })).createWritable()
        await body.stream().pipeTo(output, { signal })
      }
    } catch (error) {
      await remove(root)
      throw error
    }
  })
  void navigator.storage.persist?.().catch(() => false)
}

export async function restoreRustToolchain(developerPin: string | undefined, signal: AbortSignal) {
  signal.throwIfAborted()
  const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle(slot)
  const marker = await read(dir, 'manifest.json')
  if (marker.size > 65536) throw new Error('Invalid installed Rust toolchain.')
  const raw = new Uint8Array(await marker.arrayBuffer())
  return verifyToolchain(raw, developerPin, signal, async info => {
    signal.throwIfAborted()
    const file = await read(dir, info.url.slice(0, -3))
    if (file.size !== info.bytes) throw new Error('Installed toolchain is incomplete.')
    const bytes = new Uint8Array(await file.arrayBuffer())
    if ((await hash(bytes)) !== info.sha256)
      throw new Error('Installed toolchain hash differs. Remove it and reinstall.')
    return bytes
  })
}

export type RustLibrary = { body: Blob; digest: string }

// Only the current session knows which outputs it built. Keep those hashes in
// memory, with the bytes in OPFS when available. Never trust a directory listing
// or let an old tab write into a replacement toolchain.
export async function cacheLibraries(
  toolchain: RustToolchain,
  libs: Map<string, RustLibrary>,
  signal: AbortSignal
) {
  if (!libs.size || !verified.has(toolchain)) return libs
  try {
    return await navigator.locks.request(slot, { signal }, async () => {
      const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle(slot)
      const marker = await read(dir, 'manifest.json')
      if (
        marker.size > 65536 ||
        (await hash(new Uint8Array(await marker.arrayBuffer()))) !== toolchain.pin
      )
        return libs
      const folder = 'dependencies'
      try {
        await dir.removeEntry(folder, { recursive: true })
      } catch (error) {
        if (!(error instanceof DOMException && error.name === 'NotFoundError')) throw error
      }
      const cache = await dir.getDirectoryHandle(folder, { create: true })
      const stored = new Map<string, RustLibrary>()
      for (const [key, { body, digest }] of libs) {
        signal.throwIfAborted()
        const handle = await cache.getFileHandle(key, { create: true })
        await body.stream().pipeTo(await handle.createWritable(), { signal })
        stored.set(key, { body: await handle.getFile(), digest })
      }
      return stored
    })
  } catch {
    // Quota pressure or eviction should cost only the cache, never the package.
    signal.throwIfAborted()
    return libs
  }
}
