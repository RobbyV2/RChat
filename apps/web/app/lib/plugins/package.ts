import { readArchive, type ArchiveLimits } from '../packages/archive'
import { checkFiles, digestHex, verifyManifest, type PackageSigner } from '../packages/signature'
import { readCanonical, safeKey } from '../packages/value'
import { conflict, invalidLine, Refused, unavailable } from '../refusal'
import { arr, lit, obj, record, str } from '../schema'
import { validSha256 } from '../sha256'
import { FULL, RESERVED_REFUSAL } from './perm_text'
import { permissionIssues, type PermissionLists, type SharedHost } from './permissions'
import { compareVersion, packageVersion } from '../packages/version'
import { validatePluginWasm } from './wasm'

const MIB = 1024 * 1024
const KIB = 1024

export const pluginPackageLimits: ArchiveLimits = {
  entries: 200,
  packed: 20 * MIB,
  unpacked: 50 * MIB,
  maxFile(name) {
    switch (name) {
      case 'manifest.json':
      case 'SIGNATURE':
      case 'BUILD.json':
        return 64 * KIB
      case 'worker.js':
        return 8 * MIB
      case 'page.js':
        return null
      case 'sync.js':
        return MIB
      case 'styles.css':
        return 256 * KIB
      default:
        return !name.includes('/') || name.startsWith('assets/') ? 16 * MIB : null
    }
  },
}

const title = (max: number) =>
  str({ min: 1, max }).refine(
    s => s.trim() === s && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(s),
    'a plain label'
  )
const version = str({ max: 128 }).refine(v => !!packageVersion(v), 'a version')
const pluginId = (s: string) => safeKey(s) && /^[a-z][a-z0-9-]{1,39}$/.test(s)
const serviceName = str({ max: 64 }).refine(
  s => safeKey(s) && /^[a-z][a-z0-9_.-]*$/.test(s),
  'a service name'
)
const permList = arr(str({ min: 1, max: 260 }), { max: 128 })

const manifest = obj({
  id: str().refine(pluginId, 'a plugin ID'),
  name: title(40),
  version,
  min_app: version,
  api: lit(1),
  license: title(128),
  permissions: obj({ required: permList, optional: permList }),
  abi: lit('rchat-1').optional(),
  parts: obj({
    worker: lit('worker.js'),
    page: str().optional(),
    wasm: lit('plugin.wasm').optional(),
  }),
  hooks: obj({ use: arr(str({ min: 1, max: 128 }), { max: 128 }) }).optional(),
  settings: arr(obj({ key: serviceName }), { max: 50 }).optional(),
  depends: record(str({ min: 1, max: 256 }), { max: 24 }).optional(),
  exports: obj({ services: arr(serviceName, { max: 64 }) }).optional(),
  files: record(str().refine(validSha256, 'a file digest'), { max: 200 }),
})

const inspected = new WeakSet<object>()

export interface ServicePackage extends PermissionLists {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly license: string
  readonly source: string | null
  readonly hash: string
  readonly signer: PackageSigner | null
  readonly depends: Readonly<Record<string, string>>
  readonly services: readonly string[]
}

export const isInspected = (plugin: ServicePackage) => inspected.has(plugin)

export interface Inspection {
  appVersion: string
  hooks: ReadonlySet<string>
  sharedHost: SharedHost
  source: URL | null
  blockedKeys: ReadonlySet<string>
  pin?: string | null
  expectedHash?: string
}

const invalid = (line: string): never => {
  throw new Refused(invalidLine('package', line))
}

// Reads the authority requested by an isolated worker package. Executable parts
// remain opaque and never leave this reader.
export async function inspectServices(
  input: Uint8Array,
  policy: Inspection
): Promise<ServicePackage> {
  if (input.length > pluginPackageLimits.packed) return invalid('Choose a smaller plugin package.')
  const bytes = new Uint8Array(input)
  const source = policy.source ? new URL(policy.source.href) : null
  if (source && (source.protocol !== 'https:' || source.username || source.password))
    return invalid('Choose a plugin from a secure address.')
  const hash = digestHex(bytes)
  if (policy.expectedHash !== undefined && hash !== policy.expectedHash)
    return invalid('The package differs from the one you chose.')
  const files = await readArchive(bytes, pluginPackageLimits)
  const body = files.get('manifest.json')
  const info = body && readCanonical(body, manifest, 64 * KIB)
  if (!info || !body || !files.has(info.parts.worker) || info.parts.page !== undefined)
    return invalid('Choose a valid isolated worker plugin.')
  if (!checkFiles(files, info.files, ['manifest.json', 'BUILD.json', 'SIGNATURE']))
    return invalid('The files differ from the signed file list.')
  const wasm = files.get('plugin.wasm')
  if (!!info.parts.wasm !== !!wasm || !!info.abi !== !!wasm)
    return invalid('The plugin WebAssembly file and ABI must match the manifest.')
  if (wasm) {
    try {
      await validatePluginWasm(wasm)
    } catch {
      return invalid('Unsupported WebAssembly plugin or unavailable WebAssembly support.')
    }
  }
  const signature = files.get('SIGNATURE')
  const signer = signature ? await verifyManifest(body, signature, 'plugin') : null
  if (signer && policy.blockedKeys.has(signer.key)) return invalid('This signing key is blocked.')
  if (policy.pin !== undefined && (signer?.key ?? null) !== policy.pin)
    throw new Refused(conflict('The author key has changed. Review this plugin separately.'))

  const { id, name, version, license, permissions, depends = {} } = info
  const app = packageVersion(policy.appVersion)
  if (!app || compareVersion(app, packageVersion(info.min_app)!) < 0)
    throw new Refused(unavailable('plugin.api', `This plugin needs version ${info.min_app}.`))
  if (info.hooks?.use.some(hook => !policy.hooks.has(hook)))
    return invalid('This plugin uses an unknown hook.')
  const keys = info.settings?.map(s => s.key) ?? []
  const services = info.exports?.services ?? []
  if (
    new Set(keys).size !== keys.length ||
    new Set(services).size !== services.length ||
    Object.keys(depends).some(key => !pluginId(key) || key === id)
  )
    return invalid('Check the settings, dependencies and exported services.')
  if (
    permissions.required.includes(FULL) ||
    permissionIssues(permissions, policy.sharedHost).length
  )
    return invalid(RESERVED_REFUSAL)

  const plugin = Object.freeze({
    id,
    name,
    version,
    license,
    hash,
    signer,
    source: source?.host ?? null,
    depends: Object.freeze(depends),
    services: Object.freeze(services),
    required: Object.freeze(permissions.required),
    optional: Object.freeze(permissions.optional),
  })
  inspected.add(plugin)
  return plugin
}
