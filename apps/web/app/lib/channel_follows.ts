import { sharedRules } from './perms'
import { offChannel, Refused } from './refusal'
import { choice, jsonOr, lit, obj, union } from './schema'

export const MEMBER_POSTS_OFF = 'Only followed channels and webhooks post here'

export type ChannelWriter = 'member' | 'guest' | 'frame' | 'webhook' | 'follow' | 'edit'

export const mayPublish = (author: boolean, maySend: boolean, moderates: boolean) =>
  sharedRules().may_publish(author, maySend, moderates)

export function channelTakes(
  members: boolean,
  webhooks: boolean,
  followed: boolean,
  writer: ChannelWriter
) {
  return sharedRules().channel_takes(members, webhooks, followed, writer)
}

export const memberPostsRefusal = () => new Refused(offChannel('member_posts', MEMBER_POSTS_OFF))

export type FollowEnd = (typeof FOLLOW_ENDS)[number]
export type FollowPause = (typeof FOLLOW_PAUSES)[number]
export interface FollowInputs {
  ended: FollowEnd | null
  site: boolean
  follow_out: boolean
  follow_in_server: boolean
  follow_in_channel: boolean
  owner: 'yes' | 'no' | 'gone'
  source_live: boolean
}
export type DeliveryState = 'live' | { paused: FollowPause } | { ended: FollowEnd }

const FOLLOW_ENDS = ['not_announcement', 'source_deleted', 'removed_by_source'] as const
const FOLLOW_PAUSES = [
  'site_off',
  'source_off',
  'destination_off',
  'channel_off',
  'no_owner',
  'owner_cant_see',
  'source_removed',
] as const
const deliveryState = union(
  lit('live'),
  obj({ paused: choice(...FOLLOW_PAUSES) }),
  obj({ ended: choice(...FOLLOW_ENDS) })
)

export function followState(input: FollowInputs): DeliveryState {
  const state = jsonOr(
    sharedRules().follow_state(JSON.stringify(input)) ?? null,
    deliveryState,
    null
  )
  if (state === null) throw new Error('Invalid channel follow state')
  return state
}
