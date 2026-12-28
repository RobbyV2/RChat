import { hasBit } from '../perms'
import { channelMask } from '../selectors'
import { ChannelPermBit } from '../types'
import type { AccountSession } from '../client/session'
import type { InstanceConnection } from '../instances'
import type { OfflineOwner } from '../platform/offline_store'
import { blobs } from '../platform'
import { digestHex } from '../sha256'
import { eraseDownloads } from '../platform/web_downloads'
import { eraseLetters } from '../platform/web_letters'
import { eraseOfflineStore } from '../platform/web_offline_store'
import { jsonOr, lit, obj, str } from '../schema'
import { readLocal, writeLocal } from '../settings'
import { hostedEventChannel } from '../room_event_navigation'

const marker = obj({
  v: lit(1),
  instance: str({ min: 1, max: 256 }),
  device: str({ min: 1, max: 512 }),
})
const markerKey = (conn: InstanceConnection, username: string) =>
  conn.scoped('rchat_offline_owner:' + JSON.stringify([conn.origin, username]))

export function ownerOf(account: AccountSession) {
  const { instance, me, guest, streamer, e2ee, settings } = account.store.getState()
  if (!instance || !me || guest || streamer) return null
  const device = e2ee.device
  const encryptionEnabled = instance.e2ee && settings.e2ee === true
  if (device ? device.state !== 'active' || device.shared !== false : encryptionEnabled) return null
  const owner: OfflineOwner = {
    origin: account.conn.origin,
    instance: instance.id,
    username: me.username,
    shared: false,
    device: device?.id ?? 'personal',
    signal: account.lifetime.sessionMark(),
  }
  const key = account.conn.scoped(
    'rchat_offline_viewed:' + JSON.stringify([owner.origin, owner.instance, owner.username])
  )
  return { owner, key, device: owner.device! }
}

export function rememberOwner(account: AccountSession, owner: OfflineOwner) {
  const key = markerKey(account.conn, owner.username)
  const value = JSON.stringify({ v: 1, instance: owner.instance, device: owner.device })
  if (readLocal(key) !== value) writeLocal(key, value)
}

export function storedOwner(
  conn: InstanceConnection,
  username: string,
  signal: AbortSignal
): OfflineOwner | null {
  const raw = readLocal(markerKey(conn, username))
  const saved = jsonOr(raw && raw.length <= 2048 ? raw : null, marker, null)
  if (!saved || (conn.info?.id && conn.info.id !== saved.instance)) return null
  return {
    origin: conn.origin,
    instance: saved.instance,
    device: saved.device,
    username,
    shared: false,
    signal,
  }
}

// Keep account, site, device and file names out of the device block store.
export function pinSpace(owner: OfflineOwner) {
  const scope = JSON.stringify([owner.origin, owner.instance, owner.username, owner.device])
  return 'rchat-device-pins:1:' + digestHex(new TextEncoder().encode(scope)) + ':'
}

export async function eraseOwner(conn: InstanceConnection, owner: OfflineOwner) {
  const stored = storedOwner(conn, owner.username, owner.signal)
  if (stored?.instance === owner.instance && stored.device === owner.device)
    writeLocal(markerKey(conn, owner.username), null)
  await Promise.all([
    eraseDownloads(owner),
    eraseLetters(owner),
    eraseOfflineStore(owner),
    blobs().clear(pinSpace(owner)),
  ])
}

export function channelAllowed(
  account: AccountSession,
  server: string,
  channel: number,
  schedule = false
) {
  const s = account.store.getState()
  const target = account.viewing.instanceTarget(s, server, channel)
  const kind = s.servers[server]?.channels.find(c => c.id === channel)?.kind
  if (
    s.staffOpen.includes(channel) ||
    !target ||
    !account.viewing.canView(target) ||
    !s.me?.servers.some(row => row.name === server) ||
    (schedule
      ? hostedEventChannel(account, server, channel)?.kind !== 'voice'
      : kind !== 'text' && kind !== 'forum')
  )
    return false
  const mask = channelMask(s, server, channel)
  return (
    hasBit(mask, ChannelPermBit.ViewChannels) &&
    (schedule || hasBit(mask, ChannelPermBit.ReadHistory))
  )
}
