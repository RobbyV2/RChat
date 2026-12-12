import { deflateRawSync } from 'node:zlib'
import { sha256 } from '../../crypto/hash'
import { crc32 } from '../../packages/archive'
import { digestHex } from '../../packages/signature'
import { canonicalData } from '../../packages/value'
import { b64u, concat, utf8 } from '../../p2p/canonical'
import { publicOf, sign } from '../../p2p/keys'
import { inspectServices, type Inspection } from '../../plugins/package'
import { publicSuffixes } from '../../plugins/perm_text'

export const inspection: Inspection = {
  appVersion: '1.0.0',
  hooks: new Set(),
  sharedHost: publicSuffixes(['com', 'co.uk']),
  blockedKeys: new Set(),
  source: new URL('https://packages.example/plugin.zip'),
}

export function archive(files: [string, Uint8Array][], deflate = false): Uint8Array {
  const locals: Uint8Array[] = []
  const directory: Uint8Array[] = []
  let offset = 0
  for (const [name, body] of files) {
    const filename = utf8(name)
    const data = deflate ? new Uint8Array(deflateRawSync(body)) : body
    const header = new Uint8Array(30)
    const view = new DataView(header.buffer)
    view.setUint32(0, 0x04034b50, true)
    view.setUint16(4, 20, true)
    view.setUint16(8, deflate ? 8 : 0, true)
    view.setUint32(14, crc32(body), true)
    view.setUint32(18, data.length, true)
    view.setUint32(22, body.length, true)
    view.setUint16(26, filename.length, true)
    const entry = new Uint8Array(46)
    const dir = new DataView(entry.buffer)
    dir.setUint32(0, 0x02014b50, true)
    entry.set(header.subarray(4), 6)
    dir.setUint32(42, offset, true)
    locals.push(header, filename, data)
    directory.push(entry, filename)
    offset += header.length + filename.length + data.length
  }
  const end = new Uint8Array(22)
  const view = new DataView(end.buffer)
  view.setUint32(0, 0x06054b50, true)
  view.setUint16(8, files.length, true)
  view.setUint16(10, files.length, true)
  view.setUint32(
    12,
    directory.reduce((n, part) => n + part.length, 0),
    true
  )
  view.setUint32(16, offset, true)
  return concat(...locals, ...directory, end)
}

export const worker = utf8('opaque')
export const metadata = {
  id: 'translate',
  name: 'Translate',
  license: 'MIT',
  version: '1.2.0',
  min_app: '1.0.0',
  api: 1,
  files: { 'worker.js': digestHex(worker) },
  parts: { worker: 'worker.js' },
  permissions: { required: ['read:messages'], optional: ['read:encrypted'] },
}

export function pluginFiles(
  changes: Record<string, unknown> = {},
  seed?: Uint8Array
): [string, Uint8Array][] {
  const manifest = canonicalData({ ...metadata, ...changes })
  const files: [string, Uint8Array][] = [
    ['manifest.json', manifest],
    ['worker.js', worker],
  ]
  if (seed) {
    const body = concat(utf8('rchat-plugin-sig-v1\n'), sha256(manifest))
    files.push([
      'SIGNATURE',
      canonicalData({
        alg: 'ed25519',
        key: b64u(publicOf(seed)),
        sig: b64u(sign(seed, body)),
      }),
    ])
  }
  return files
}

export const samplePlugin = (changes: Record<string, unknown> = {}) =>
  inspectServices(archive(pluginFiles(changes)), inspection)
