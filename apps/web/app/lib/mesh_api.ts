// First-party account operations in infrastructure/mesh.rs. Keep these on
// the normal authenticated, versioned request path, including cancellation.
import { operation } from './asks'
import { ops } from './api/gen'
import { arr, bool, int, lit, obj, str, type Infer } from './schema'

const id = int({ min: 1 })
const uint = int({ min: 0, max: 0xffffffff })
const unique = <T>(values: T[]) => new Set(values).size === values.length
const scope = str().refine(
  s => /^[cd][1-9]\d*$/.test(s) && Number.isSafeInteger(+s.slice(1)),
  'a hosted space'
)
export const meshScopes = arr(scope, { max: 32 }).refine(unique, 'unique spaces')
const device = obj({
  id,
  device_id: str({ min: 1, max: 128 }).refine(s => /^[a-zA-Z0-9_.-]+$/.test(s), 'a device id'),
  node_num: int({ min: 1, max: 0xfffffffe }),
  scopes: meshScopes,
})
const devices = obj({
  instance_id: str({ min: 1 }),
  kem_public: str({ min: 1 }),
  rate_secs: int({ min: 10, max: 3600 }),
  days_kept: int({ min: 1, max: 90 }),
  devices: arr(device).refine(
    rows => unique(rows.map(d => d.id)) && unique(rows.map(d => d.device_id)),
    'unique mesh devices'
  ),
})
const pairing = str({ min: 22, max: 22 })
const members = obj({
  pairings: arr(obj({ pairing, account: str(), send: bool }), { max: 500 }),
  next: id.nullable(),
})
const root = obj({ row: id, day: uint, wire: str({ min: 1 }), floor: uint.nullable() })
// Today and up to MESH_DAYS_AHEAD future days. Day zero and counter zero
// are valid, while two competing roots for the same day are ambiguous.
const roots = arr(root, { max: 31 }).refine(
  list => list.length > 0 && unique(list.map(r => r.day)),
  'one root per day'
)
const paired = obj({
  id,
  scopes: arr(obj({ scope, pairing, send: bool, roots, members }), { max: 32 }).refine(
    rows => rows.length > 0 && unique(rows.map(s => s.scope)),
    'a single key schedule for each paired space'
  ),
})
const policy = obj({ enabled: bool })

export type MeshDevices = Infer<typeof devices>
export type MeshDevice = Infer<typeof device>
export type MeshPair = Omit<MeshDevice, 'id'> & { ciphertext: string }
export type MeshPaired = Infer<typeof paired>

// Preserve the generated routes and tighten response validation for radio
// limits, numeric identifiers and hosted scopes before using device data.
const mesh_devices = { ...ops.mesh_devices, ok: devices }
const pair_mesh_device = { ...ops.pair_mesh_device, ok: paired }
const unpair_mesh_device = { ...ops.unpair_mesh_device, ok: obj({ ok: lit(true) }) }
const server_mesh = { ...ops.server_mesh, ok: policy }
const set_server_mesh = { ...ops.set_server_mesh, ok: policy }

export const meshApi = {
  devices: (signal: AbortSignal) => operation(mesh_devices, { signal }),
  pair: (body: MeshPair, signal: AbortSignal) => operation(pair_mesh_device, { body, signal }),
  unpair: (id: number, signal: AbortSignal) =>
    operation(unpair_mesh_device, { path: { id }, signal }),
  policy: (name: string, signal: AbortSignal) => operation(server_mesh, { path: { name }, signal }),
  setPolicy: (name: string, enabled: boolean, signal: AbortSignal) =>
    operation(set_server_mesh, { path: { name }, body: { enabled }, signal }),
}
