// Realtime shapes the client sends and keeps.
import type { ThreadPings } from './api/gen'
import type { MediaSources } from './media_watch'

// Unseen pings of a scope: `pings` counts thread pings too; `pings_until` is the highest unseen
// ping id outside threads.
export interface PingSummary {
  pings?: number
  pings_until?: number
  mention_until?: number
  thread_pings?: ThreadPings[]
}

// Whether a hoster is online and which of their files we can read. Peer ids are never shared
// this way; a download asks for one with `p2p_peer`.
export interface P2pAvailability {
  ids: string[]
  online: boolean
}

export interface RtcPayload {
  description?: RTCSessionDescriptionInit
  candidate?: RTCIceCandidateInit
  muted?: boolean
  cam?: boolean
  // A screen share goes out on its own slot; old clients ignore this.
  screen?: boolean
  // Published captures and the captures this connection explicitly chose to receive.
  sources?: MediaSources
  watch?: MediaSources
  // Asks for a still picture of the sender's share with this id (share_preview.ts).
  preview?: string
  // Asks the impolite side for an ICE restart.
  restart?: boolean
  // The sender's session, and the session of ours it is meant for.
  sid?: string
  rsid?: string
  // The sender's frame key for a call that seals with its own keys: an id and a 32-byte secret
  // (base64url). Older apps ignore it, and their links stay plain.
  fk?: { id: number; k: string }
}

export type VoiceStageAction =
  | { action: 'raise_hand' | 'lower_hand' | 'end' }
  | { action: 'invite' | 'move_up' | 'move_down'; username: string }
  | { action: 'mute'; username: string; muted: boolean }
  | { action: 'spotlight'; users: string[] }
  | { action: 'start'; topic: string; event_id?: number }

export type VoiceMsg =
  | { type: 'voice_join'; channel_id: number; muted?: boolean; deafened?: boolean }
  | { type: 'voice_leave' }
  | { type: 'voice_audio'; muted: boolean; deafened: boolean; camera?: boolean; screen?: boolean }
  | {
      type: 'voice_stage'
      channel_id: number
      action: VoiceStageAction
    }
  | {
      type: 'call_start'
      attempt_id?: number
      dm_id: number
      p2p?: boolean
      video?: boolean
      peer_id?: string
      relays?: string[]
    }
  | { type: 'call_accept'; attempt_id?: number; dm_id: number; peer_id?: string; relays?: string[] }
  | { type: 'call_decline' | 'call_leave'; dm_id: number }
  | {
      type: 'p2p_hosting'
      peer_id: string
      ids: string[]
      relay_sets?: { hosts: string[]; ids: string[] }[]
    }
  | { type: 'p2p_who'; hosters: string[] }
  | { type: 'p2p_peer'; message_id: number; peer_id: string }
  | {
      type: 'rtc_signal'
      to: string
      channel_id: number | null
      dm_id: number | null
      payload: RtcPayload
    }

// A guest's voice in a published P2P server: join a channel, leave it, and negotiate with the
// others there.
export type RoomVoiceMsg =
  | { type: 'room_voice_join'; publication: string; channel: string }
  | { type: 'room_voice_leave' }
  | { type: 'room_rtc'; to: string; payload: RtcPayload }

export type WsStatus = 'green' | 'yellow' | 'red'

// The device theme. Black is a separate high-contrast mode with its own surface
// tones, while retaining the same accent-derived roles as the dark scheme.
export type Theme = 'dark' | 'light' | 'black'
