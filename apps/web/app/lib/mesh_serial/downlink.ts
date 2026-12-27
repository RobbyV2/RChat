import { ops } from '../api/gen'
import { operation } from '../asks'
import { meshScopes, type MeshDevice } from '../mesh_api'
import { int, obj, type Infer } from '../schema'

const settings = obj({
  device: int({ min: 1 }).nullable(),
  scopes: meshScopes,
}).refine(row => row.device !== null || !row.scopes.length, 'choices for a paired device')
export type Downlinks = Infer<typeof settings>

const mesh_settings = { ...ops.mesh_settings, ok: settings }
const set_mesh_settings = { ...ops.set_mesh_settings, ok: settings }
export const readDownlinks = (signal: AbortSignal) => operation(mesh_settings, { signal })

// A GET lists only this session's choices, while the devices list includes
// every session of the account. Never infer a match from the radio number.
export function downlinkDevice(devices: readonly MeshDevice[], value: Downlinks) {
  const matching = devices.filter(d => d.id === value.device)
  return matching.length === 1 && value.scopes.every(s => matching[0].scopes.includes(s))
    ? matching[0]
    : null
}

export function channelLimit(value: Downlinks, space: string) {
  return (
    space.startsWith('c') &&
    !value.scopes.includes(space) &&
    value.scopes.filter(s => s.startsWith('c')).length >= 3
  )
}

export function changeDownlink(
  device: MeshDevice,
  value: Downlinks,
  space: string,
  enabled: boolean,
  signal: AbortSignal
) {
  signal.throwIfAborted()
  if (!downlinkDevice([device], value) || !device.scopes.includes(space))
    throw new Error('Refresh the paired node before changing delivery.')
  if (enabled && channelLimit(value, space)) throw new Error('Choose up to three text channels.')
  return operation(set_mesh_settings, {
    body: { device: device.id, scope: space, enabled },
    signal,
  })
}
