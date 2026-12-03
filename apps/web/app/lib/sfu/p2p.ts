import type { InstanceConnection } from '../instances'
import type { IceCache } from '../ice'
import { openSfuPeer } from '../ice'
import type { RtcTarget, SfuPlan } from '../rtc'
import type { Voice } from '../p2p/voice'
import { e2eeSupported } from './e2ee'
import { SfuClient, sfuLink, type SfuKeys, type SocketLike } from './client'

// The instance's media server for a voice channel of a P2P server: offered while the instance
// runs it, its `sfu` switch is on and this device can seal frames. Only participants on the same
// instance meet there; every frame is sealed with the call's P2P frame keys.
export const p2pSfu = (deps: {
  conn: InstanceConnection
  ice: IceCache
  sfuOn: () => boolean
  at: () => number
  voice: () => Voice | null
}): SfuPlan => {
  const { conn, ice } = deps
  const inChannel = (t: RtcTarget) => {
    const voice = deps.voice()
    const here = voice?.current()
    return here && t.p2pRoom === here.room && t.ch === here.ch ? voice : null
  }
  return {
    offered: t => conn.info?.sfu === true && deps.sfuOn() && inChannel(t)?.sfuKeys() != null,
    at: deps.at,
    e2ee: () => 'required',
    peerOk: (t, user) => inChannel(t)?.sfuPeer(user) === true,
    session: t => inChannel(t)?.sfuRid() ?? '',
    open: (t, events) => {
      const voice = inChannel(t)
      const keys = voice?.sfuKeys()
      const rid = voice?.sfuRid()
      if (!voice || !keys || !rid) throw new Error('Not in this voice channel')
      const userOf = (sid: string) => voice.sfuUser(sid)
      const sealed: SfuKeys = {
        forSender: source => keys.forSender(source),
        get: (id, instance) => keys.get(id, instance),
        onRotate: cb => keys.onRotate(cb),
        from: sid => keys.of(() => userOf(sid)),
      }
      const client = new SfuClient({
        socket: () => conn.sfuSocket() as unknown as SocketLike,
        peer: config => openSfuPeer(ice, config),
      })
      const link = sfuLink(client, { kind: 'p2p', rid }, events, { keys: sealed, userOf })
      return {
        join: async mic => {
          if (!e2eeSupported()) throw new Error('Encoded transforms are not supported')
          await keys.ready()
          await link.join(mic)
          voice.sfuJoined(rid, Number(client.sid))
        },
        leave: () => {
          link.leave()
          if (client.sid !== null) voice.sfuJoined(rid, null)
        },
        refresh: () => link.refresh?.(),
      }
    },
  }
}
