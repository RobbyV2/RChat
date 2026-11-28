// Shapes of servers, channels and messages the client keeps besides the API types.
import type { BanResp, ChannelPerm, MediaRef, SealView } from './api/gen'

export interface ConfirmChoice {
  value: string
  label: string
  detail: string
  danger: boolean
}

// What a rule is set to: masks, the three flags, or a rule as listed with its flags changed.
export type ChannelPermInput =
  | { subject: string; allow: bigint; deny: bigint; mode?: 'override' | 'merge' }
  | Pick<ChannelPerm, 'subject' | 'can_view' | 'can_send' | 'can_read_history'>
  | ChannelPerm

export type BanResult = BanResp

export type StoredSeal = SealView

export type MessageMedia = MediaRef

export type MessageKind = 'user' | 'poll' | 'call' | 'pin' | 'join' | 'leave' | 'storage'

export type CallOutcome = 'missed' | 'declined' | 'completed'
