import type { AccountSession } from '../client/session'
import { postGuest } from '../guest_chat'
import { sendChannelPost } from '../hosted_slowmode'
import { outgoing } from '../link_safety'

export async function postGuestMessage(
  account: AccountSession,
  server: string,
  channel: number,
  text: string,
  reply?: number,
  thread?: number
) {
  const content = outgoing(account.store.getState().linkPrefs, text)
  const message = await account.lifetime.live(
    sendChannelPost(account, 'c' + channel, () =>
      postGuest(account, server, { channel }, { content, reply_to: reply, thread_root_id: thread })
    )
  )
  if (!message) throw new Error('Message not sent')
  account.store.getState().applyWsEvent({
    type: 'message',
    server,
    channel_id: channel,
    dm_id: null,
    dm_users: null,
    message,
  })
  return message
}
