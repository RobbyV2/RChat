import { probeWasm } from './capabilities'
import { builtModule, rulesBase } from './perms_load'
import { capabilities } from './platform'

export interface MeshRules {
  mesh_text_budget(text: string, reply: string): number | undefined
  mesh_rate_secs(preset: string): number | undefined
}

export type CardReader = (cid: string, bytes: Uint8Array, now: number) => string | undefined
export interface NetworkRules extends MeshRules {
  address_anchor: CardReader
}

export const NETWORK_MODULE = 'rchat_network_wasm'
let pending: Promise<NetworkRules> | null = null

// Mesh compression and card verification are only needed in network settings.
// A failed download can be retried by reopening the panel.
export async function networkRules(): Promise<NetworkRules | null> {
  if (!capabilities().wasm || !probeWasm()) return null
  pending ??= builtModule<NetworkRules>(rulesBase(), NETWORK_MODULE)().catch((error: unknown) => {
    pending = null
    throw error
  })
  return pending
}
