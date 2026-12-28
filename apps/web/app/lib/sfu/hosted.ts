import type { InstanceConnection } from '../instances'
import type { IceCache } from '../ice'
import { openSfuPeer } from '../ice'
import type { RtcTarget, SfuPlan } from '../rtc'
import { instanceLocal, limitsFor } from '../p2p/user_limits'
import { SfuClient, sfuLink, type HostedSfuTarget, type SocketLike } from './client'

const targetOf = (t: RtcTarget): HostedSfuTarget | null =>
  t.channelId !== undefined
    ? { kind: 'voice', channel_id: t.channelId }
    : t.dmId !== undefined
      ? { kind: 'dm', dm_id: t.dmId }
      : null

// The instance's media server for its own voice channels and DM calls: offered while the
// instance runs it and its `sfu` switch is on, for a signed-in account.
export const hostedSfu = (
  conn: InstanceConnection,
  ice: IceCache,
  view: () => { me: string | null; sfuOn: boolean }
): SfuPlan => ({
  offered: t => {
    const { me, sfuOn } = view()
    return conn.info?.sfu === true && sfuOn && me !== null && targetOf(t) !== null
  },
  at: () => {
    const { me } = view()
    return (me ? limitsFor(me, conn) : instanceLocal(conn.info)).voice.sfuAt
  },
  e2ee: () => 'none',
  open: (t, events, seal) => {
    const target = targetOf(t)
    if (!target) throw new Error('Not a hosted call')
    const client = new SfuClient({
      socket: legacy => conn.sfuSocket(legacy) as unknown as SocketLike,
      peer: config => openSfuPeer(ice, config),
    })
    return sfuLink(client, target, events, seal ? { seal } : {})
  },
})
