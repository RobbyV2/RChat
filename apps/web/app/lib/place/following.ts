import { operation, sendTo } from '../asks'
import { ops } from '../api/gen'
import type { AccountSession } from '../client/session'
import { readLocal, writeLocal } from '../settings'
import { errorText } from '../slices/ctx'
import { defineFeature, featureAt, isUnsupported, notInDms } from './feature'
import type { HostedServer, P2pRoom, Place } from './place'

export interface Following {
  publish(channel: string, message: string, on: boolean): void
}

const notices = (account: AccountSession) => account.store.getState()

function publication(
  account: AccountSession,
  who: () => string | null,
  change: (channel: string, message: string, on: boolean) => Promise<void>,
  count: (channel: string) => number | null
): Following {
  return {
    publish(channel, message, on) {
      const owner = who()
      if (!owner) return
      const session = account.lifetime.sessionMark()
      const key = account.conn.scoped('rchat_publish_confirm_' + owner)
      const send = account.lifetime.inSession(async (remember: boolean) => {
        if (session.aborted || who() !== owner) return
        try {
          await change(channel, message, on)
          if (session.aborted || who() !== owner) return
          if (remember) writeLocal(key, '1')
          notices(account).showToast(on ? 'Published to followers' : 'Unpublished')
        } catch (err) {
          if (!session.aborted && who() === owner) notices(account).showToast(errorText(err))
        }
      })
      if (!on || readLocal(key) === '1') {
        void send(false)
        return
      }
      const n = count(channel)
      const body =
        n === null
          ? 'Servers that follow this channel will receive this message.'
          : `It goes to ${n} ${n === 1 ? 'server that follows' : 'servers that follow'} this channel.`
      notices(account).askConfirm({
        title: 'Publish to followers?',
        body: body + ' Edits and deletes reach them too.',
        confirm: 'Publish',
        remember: "Don't ask again",
        action: (_choice, _reason, remember) => void send(remember === true),
      })
    },
  }
}

const hosted = ({ account, server }: HostedServer) =>
  publication(
    account,
    () => account.store.getState().me?.username ?? null,
    async (channel, message, on) => {
      const room = account.store.getState().servers[server]
      if (!room?.channels.some(c => String(c.id) === channel && c.announcement))
        throw new Error('Channel not found')
      const id = Number(message)
      if (!Number.isSafeInteger(id) || id <= 0) throw new Error('Message not found')
      if (on) await sendTo(account, operation(ops.publish_message, { path: { id } }))
      else await sendTo(account, operation(ops.unpublish_message, { path: { id } }))
    },
    () => null
  )

const peer = ({ app, room }: P2pRoom) =>
  publication(
    app.owner,
    () => app.useP2p.getState().me,
    async (channel, message, on) => {
      const v = app.useP2p.getState().servers[room]
      if (!v?.channels.some(c => c.id === channel && c.announcement))
        throw new Error('Channel not found')
      const problem = await app.p2pServer.publishMessage(room, message, on)
      if (problem) throw new Error(problem)
    },
    () => null
  )

export const following = defineFeature<Following>('following', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})

export function publishIn(place: Place, channel: string, message: string, on: boolean) {
  const f = featureAt(following, place)
  if (!isUnsupported(f)) f.publish(channel, message, on)
}
