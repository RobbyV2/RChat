import { sharedRules } from './perms'
import { offChannel, Refused } from './refusal'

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
