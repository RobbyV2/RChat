import { webSerialMesh } from './mesh_serial'
import type { MeshRules } from './network_rules'

export type { MeshRules } from './network_rules'

export const LICENSED =
  'This node is in licensed (ham) mode. Amateur rules in many countries forbid encrypted messages, and RChat only sends encrypted ones. Turn off licensed mode in the Meshtastic app to use this node.'
export const TOO_LONG = "Too long for mesh. Send it when you're online, or shorten it."
export const NEED_ACCOUNT = 'Mesh needs an account'

export type MeshReply = 'mesh' | 'event' | number | null

export function meshBudget(rules: MeshRules, text: string, reply: MeshReply) {
  if (typeof reply === 'number' && (!Number.isSafeInteger(reply) || reply < 1))
    throw new Error('Invalid reply')
  const left = rules.mesh_text_budget(text, reply === null ? '' : String(reply))
  return { left, fits: left !== undefined && left >= 0 && !!text.trim() }
}

// Only a node adapter can supply this reading. Unknown license state, preset
// or node number always prevents setup. There is no manual node number field.
export interface MeshNode {
  number: number
  isLicensed: boolean | null
  preset: string
  link: 'Bluetooth' | 'USB' | 'Wi-Fi'
  heard?: number
  gatewayHops?: number
  nextMessageAt?: number
}

export function nodeRate(rules: MeshRules, node: MeshNode) {
  if (node.isLicensed === true) throw new Error(LICENSED)
  if (node.isLicensed !== false) throw new Error("Couldn't verify licensed mode on this node.")
  if (!Number.isInteger(node.number) || node.number <= 0 || node.number >= 0xffffffff)
    throw new Error('Invalid node number.')
  const rate = rules.mesh_rate_secs(node.preset)
  if (!rate) throw new Error('Unsupported modem preset.')
  return rate
}

export const nodeLabel = (number: number) => '!' + number.toString(16).padStart(8, '0')

// An adapter is supplied by the host only where a real Meshtastic link is
// available. Selecting/reading a node must leave its configuration untouched.
export interface MeshLink {
  readonly peer?: import('./mesh_serial/peer').PeerRadio
  read(signal: AbortSignal): Promise<MeshNode>
  // Recheck the selected node and its license before making either change.
  setup(node: number, changes: MeshConsent, signal: AbortSignal): Promise<MeshNode>
  close(): void
}

export type MeshConnector = (signal: AbortSignal) => Promise<MeshLink>

// Registered once by a host that supplies its own node link. The connector
// holds no account or open node. Each selection belongs to the calling session.
let connector: MeshConnector | null = null
export const meshConnector = () => connector ?? webSerialMesh()
export const setMeshConnector = (connect: MeshConnector | null) => {
  connector = connect
}

export interface MeshConsent {
  addRchatChannel: true
  okToMqtt: boolean
}

export function checkMeshNode(
  rules: MeshRules,
  reviewed: MeshNode,
  current: MeshNode,
  consent: MeshConsent
) {
  if (consent.addRchatChannel !== true || typeof consent.okToMqtt !== 'boolean')
    throw new Error('Review the node changes before setting up mesh.')
  nodeRate(rules, reviewed)
  nodeRate(rules, current)
  if (
    current.number !== reviewed.number ||
    current.preset !== reviewed.preset ||
    current.link !== reviewed.link
  )
    throw new Error('The node changed. Review its settings again.')
}
