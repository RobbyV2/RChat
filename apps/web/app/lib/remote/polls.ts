import { ask, ops, sendTo, type Ask } from '../asks'
import type { ChannelCan } from '../channel_perms'
import type { AccountSession } from '../client/session'
import { constant, fromStore } from '../place/live'
import type { PollOps } from '../place/polls'
import { ballotBody } from '../polls'
import { errorText } from '../slices/ctx'
import type { Message, Poll } from '../types'
import { joinDisabled, remoteUsername } from './servers'

// Relay every action to the original holder. A message with the same id
// in the local store must never be updated by a remote vote.
export function remotePoll(
  account: AccountSession,
  host: string,
  message: Message,
  can: ChannelCan,
  own: boolean,
  changed: (poll: Poll) => void
): PollOps {
  const signal = account.lifetime.sessionMark()
  const path = { host, id: message.id }
  const readable = fromStore(account.store, s => !signal.aborted && !joinDisabled(s))
  const invalid = 'This remote poll is unavailable.'
  const update = async (request: Ask<Poll>) => {
    if (!readable.get()) return invalid
    try {
      const poll = await sendTo(account, request)
      if (!readable.get()) return invalid
      changed(poll)
      return null
    } catch (e) {
      return errorText(e)
    }
  }
  return {
    me: own ? message.author.username : null,
    peer: false,
    remote: true,
    optionsKey: JSON.stringify([host, message.id]),
    readable,
    manage: constant(can.manage || (can.send && own)),
    reopen: constant(can.polls),
    at: () => message.poll ?? null,
    vote: picked =>
      message.poll
        ? update(
            ask.call(ops.remote_vote, { path, signal, body: ballotBody(message.poll, picked) })
          )
        : Promise.resolve(invalid),
    retract: () => update(ask.call(ops.remote_retract_vote, { path, signal })),
    add: (text, emoji) =>
      update(ask.call(ops.remote_add_option, { path, signal, body: { text, emoji } })),
    setOpen: open =>
      update(
        open
          ? ask.call(ops.remote_reopen_poll, { path, signal })
          : ask.call(ops.remote_close_poll, { path, signal })
      ),
    voters: async (option, cursor) => {
      if (!readable.get()) throw new Error(invalid)
      const page = await sendTo(
        account,
        ask.call(ops.remote_voters, { path, signal, query: { option, cursor, limit: 50 } })
      )
      if (!readable.get()) throw new Error(invalid)
      return {
        next: page.next ?? null,
        items: page.items.map(v => ({
          ...v,
          user: { ...v.user, username: remoteUsername(v.user.username, host), avatar_image: null },
        })),
      }
    },
  }
}
