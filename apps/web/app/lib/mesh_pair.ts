import { sendTo } from './asks'
import { randomHex } from './bytes'
import { hostedMask } from './channel_perms'
import type { AccountSession } from './client/session'
import { currentServer } from './current_server'
import { b64u, unb64u } from './e2ee/bytes'
import { scopeOf } from './e2ee/mls_client'
import { meshApi, type MeshDevice, type MeshDevices } from './mesh_api'
import { forgetMeshKey, keepMeshPairing, prepareMeshKey } from './mesh_keys'
import {
  NEED_ACCOUNT,
  checkMeshNode,
  type MeshConsent,
  type MeshLink,
  type MeshNode,
  type MeshRules,
} from './mesh'
import { personName, serverName, type NameValue } from './names'
import { asAccount } from './people'
import { ChannelPermBit, hasPerm } from './perm_bits'
import { dmDelivery } from './slices/e2ee'
import type { RChatState } from './store_types'

export interface MeshSpace {
  scope: string
  name: NameValue
  channel?: string
}

// Enumerate only joined, loaded, readable text channels and plain-delivery
// hosted DMs. A server preview and a held encrypted DM are never candidates.
export function meshSpaces(s: RChatState): MeshSpace[] {
  if (s.guest || !s.me) return []
  const spaces: MeshSpace[] = []
  for (const { name } of s.me.servers) {
    const detail = currentServer(s, name)
    if (!detail || detail.preview || (detail.gate && detail.gate.state !== 'in')) continue
    for (const ch of detail.channels) {
      if (ch.kind !== 'text') continue
      const mask = hostedMask(detail, ch.id, 0n, true)
      if (hasPerm(mask, ChannelPermBit.ViewChannels))
        spaces.push({ scope: 'c' + ch.id, name: serverName(detail), channel: ch.name })
    }
  }
  for (const dm of s.dms) {
    if (dm.closed || s.blocked[dm.other.username] || s.e2ee.dms[dm.id]) continue
    const delivery = dmDelivery(s, dm)
    if ('send' in delivery && delivery.send === 'plain')
      spaces.push({ scope: 'd' + dm.id, name: personName(asAccount(dm.other, 'dm')) })
  }
  return spaces
}

function owner(account: AccountSession, signal: AbortSignal) {
  signal.throwIfAborted()
  const { me, guest } = account.store.getState()
  if (!me || guest || account.mode !== 'shown') throw new Error(NEED_ACCOUNT)
  return scopeOf(account.conn.origin, me.username)
}

export interface MeshReview {
  signal: AbortSignal
  current: () => boolean
  site: MeshDevices
  node: MeshNode
  rate: number
  spaces: MeshSpace[]
  link: MeshLink
  rules: MeshRules
}

export async function pairNode(
  account: AccountSession,
  review: MeshReview,
  changes: MeshConsent,
  scopes: string[]
) {
  const { site, node: reviewed, rules, link, signal, current } = review
  const scope = owner(account, signal)
  const check = () => {
    const state = account.store.getState()
    if (!current() || owner(account, signal) !== scope || state.instance?.id !== site.instance_id)
      throw new Error('This pairing request is no longer current.')
    if (state.e2ee.device?.shared) throw new Error('Mesh pairing requires a personal device.')
    const allowed = new Set(meshSpaces(state).map(space => space.scope))
    if (
      !scopes.length ||
      scopes.length > 32 ||
      new Set(scopes).size !== scopes.length ||
      scopes.some(value => !allowed.has(value) || !review.spaces.some(s => s.scope === value))
    )
      throw new Error('Choose up to 32 available spaces.')
  }
  check()
  checkMeshNode(rules, reviewed, await link.read(signal), changes)
  check()
  const key = unb64u(site.kem_public)
  if (!key) throw new Error('Invalid mesh pairing key.')
  const device = randomHex(16)
  const ciphertext = b64u(await prepareMeshKey(scope, device, key, signal))
  let registered: number | undefined
  try {
    check()
    const body = { device_id: device, node_num: reviewed.number, ciphertext, scopes }
    const paired = await sendTo(account, meshApi.pair(body, signal))
    if (site.devices.some(d => d.id === paired.id))
      throw new Error('This device is already paired.')
    registered = paired.id
    if (
      paired.scopes.length !== scopes.length ||
      scopes.some(scope => !paired.scopes.some(s => s.scope === scope))
    )
      throw new Error('The instance returned different mesh spaces.')
    check()
    await keepMeshPairing(scope, site.instance_id, body, paired, signal)
    // A refusal by the instance leaves the physical node untouched.
    checkMeshNode(rules, reviewed, await link.read(signal), changes)
    check()
    const node = await link.setup(reviewed.number, changes, signal)
    checkMeshNode(rules, reviewed, node, changes)
    return { id: paired.id, readOnly: paired.scopes.filter(s => !s.send).length }
  } catch (error) {
    // Only roll back the fresh row, never another session's pairing.
    if (registered !== undefined) {
      if (!current() || signal.aborted) throw error
      try {
        await sendTo(account, meshApi.unpair(registered, signal))
      } catch {
        throw new Error('Setup stopped. Refresh status and disconnect the new pairing.')
      }
    }
    await forgetMeshKey(scope, device)
    throw error
  }
}

export async function unpairNode(account: AccountSession, device: MeshDevice, signal: AbortSignal) {
  const scope = owner(account, signal)
  await sendTo(account, meshApi.unpair(device.id, signal))
  await forgetMeshKey(scope, device.device_id)
}
