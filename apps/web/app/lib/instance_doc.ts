// An instance's document, read from this and other instances (older ones too).
import type { AuthInfo, BulkLimits, E2eeLimits, Features, ScreenShareLimits } from './api/gen'

// Older sites omit optional capabilities. They default to allowing P2P attachments.
export type InstanceFeatures = { workspace_apps?: boolean } & Pick<
  Features,
  'guests' | 'uploads' | 'previews' | 'identity_assertions'
> &
  Partial<
    Pick<
      Features,
      | 'bulk'
      | 'p2p_attachments'
      | 'p2p_backup'
      | 'sessions'
      | 'forward_attachment_choice'
      | 'web_push'
      | 'peer_wakes'
      | 'thread_follows'
    >
  >

export interface InstanceLimits {
  message_chars: number
  name_chars: number
  upload_bytes: number
  avatar_upload_bytes?: number
  voice_room_max?: number
  screen_share?: ScreenShareLimits
  media_retention_secs: number
  page_size: number
  assertion_ttl_secs: number
  // Whether the instance limits how much is kept longer than the default lifetime. Not every
  // server sends it.
  upload_kept_limited?: boolean
  // P2P_LIMITS: `local.<section>.<key>` and `agreed.<key>` to a number. Not every server sends it.
  p2p?: Record<string, number>
  p2p_backup_bytes?: number
  // Realtime reconnect and reload timings in milliseconds. Not every server sends them.
  reconnect_base_ms?: number
  reconnect_cap_ms?: number
  reconnect_floor_ms?: number
  resync_jitter_ms?: number
  catch_up_delay_ms?: number
  // End-to-end encryption limits. Not every server sends them.
  e2ee?: E2eeLimits
  // Bulk history download limits. Not every server sends them.
  bulk?: BulkLimits
}

// ICE servers the instance offers for P2P connections; absent on instances before API 1.1.
export interface InstanceIce {
  stun: string[]
  turn: boolean
  relay: boolean
  stream?: boolean
  turns?: string[]
}

export interface IceServerEntry {
  urls: string[]
  username?: string
  credential?: string
}

export interface InstanceInfo {
  // Public identities only. Build paths, switches and health belong to the admin API.
  plugins?: {
    id: string
    name: string
    version: string
    tier: string
    kind: string
    hash: string
  }[]
  // Present when this site advertises the instance protocol.
  fed?: { endpoint: string; majors: number[]; features: string[] }
  auth?: AuthInfo
  software: 'rchat'
  id: string
  name: string
  host: string
  version: string
  api_version: string
  // Served versions; absent on instances from before API versions (see `api_version.ts`).
  api_versions?: string[]
  public_url: string
  api_url: string
  ws_url: string
  // Absent while the instance has P2P and P2P attachments off.
  peerjs_url?: string
  instance_url: string
  jwks_uri: string
  ice?: InstanceIce
  features: InstanceFeatures
  limits: InstanceLimits
  // Not every server sends it.
  e2ee?: boolean
  // The encryption delivery service's public key; null until encryption was first on.
  e2ee_ds_key?: string | null
  sfu?: boolean
  widgets?: boolean
}
