import { statusOf } from '../api_errors'
import { retryWakeRemoval } from '../p2p/wake_receipts'
import { notifications } from '../platform'
import { allowNotifications } from '../platform/notifications'
import { mobileSubscription, nativePushShell } from '../platform/mobile_push'
import { ops, type PushConfig } from '../api/gen'
import { operation, sendTo } from '../asks'
import { accountPath, messagePath, parseAccountPath, parsePath, viewPath } from '../view'
import {
  browserPushSubscription,
  deviceHandle,
  devicePush,
  newPushDevice,
  previewKey,
  savePushDevice,
  stopDevicePush,
  writePushDisplay,
  type PushDevice,
} from '../push_device'
import { client } from './client'
import { heldLinkSession } from './instance_links'
import type { AccountSession } from './session'

export const pushConfig = (signal?: AbortSignal) => operation(ops.push_config, { signal })

export const allowsSealedPreviews = (site: PushConfig) =>
  site.sealed_previews === true && site.previews_allowed

export function finishPeerWakeRemoval(account: AccountSession, username: string, local?: string) {
  return retryWakeRemoval(
    account,
    username,
    async (device, target) => {
      await sendTo(account, operation(ops.end_peer_wakes, { path: { device, target } }))
    },
    local
  )
}

type DeviceAction =
  | { kind: 'enable' | 'disable' | 'dismiss' | 'resume' }
  | { kind: 'previews' | 'sound'; value: boolean }

export async function enableDevicePush(account: AccountSession) {
  const session = account.lifetime.sessionMark()
  await allowNotifications(notifications(), nativePushShell())
  if (!session.aborted) await changePushDevice(account, { kind: 'enable' })
}

export async function changePushDevice(account: AccountSession, action: DeviceAction) {
  const username = account.store.getState().me?.username
  const origin = account.conn.origin
  const mark = account.lifetime.sessionMark()
  const signedIn = () => {
    const s = account.store.getState()
    return (
      s.me?.username === username &&
      !s.signedOut &&
      !s.authExpired &&
      !s.guest &&
      mark === account.lifetime.sessionMark()
    )
  }
  if (!username || !signedIn()) return
  return client.device.withPushLock(devicePush.key(origin, username), async () => {
    if (!signedIn()) return
    const previous = devicePush.read(origin, username)
    if (action.kind === 'resume' && !previous?.enabled && !previous?.removing) return
    if (action.kind === 'resume' && previous?.enabled)
      void finishPeerWakeRemoval(account, username).catch(() => {})
    const device = previous ?? newPushDevice()
    if ((action.kind === 'sound' || action.kind === 'previews') && !device.enabled) return
    const save = (update: Partial<PushDevice>) =>
      savePushDevice(origin, username, { ...device, ...update })
    if (action.kind === 'dismiss') return save({ dismissed: true })

    async function unregister() {
      if (!signedIn()) return
      await Promise.all([
        stopDevicePush(device.id),
        sendTo(account, operation(ops.delete_push_subscription, { path: { id: device.id } })).catch(
          e => {
            if (statusOf(e) !== 404) throw e
          }
        ),
      ])
      save({ enabled: false, removing: false, dismissed: true })
    }

    if (action.kind === 'disable' || (device.removing && action.kind === 'resume')) {
      save({ enabled: false, dismissed: true, removing: true })
      return unregister()
    }
    const mobile = nativePushShell()
    const previews = action.kind === 'previews' ? action.value : device.previews
    const sound = action.kind === 'sound' ? action.value : device.sound
    const covered = () => account.store.getState().streamer
    // Apply a stricter local choice even when the site is offline or an old delivery is in flight.
    if (!mobile || device.enabled)
      await writePushDisplay(
        device.id,
        device.enabled && device.previews && previews,
        covered(),
        sound
      )
    if (!signedIn()) return
    const config = await sendTo(account, pushConfig())
    if (!signedIn()) return
    if (!config.enabled || (!mobile && !config.public_key))
      throw new Error('Your site has turned off background notifications.')
    if (notifications().permission() !== 'granted')
      throw new Error(
        mobile
          ? 'Allow notifications in your phone’s app settings.'
          : 'Allow notifications in your browser’s site settings to enable them here.'
      )
    // Save the handle before asking the browser for an external subscription.
    if (!previous) save({})
    const fresh = !device.enabled
    try {
      const choice = {
        device: device.id,
        sound,
      }
      const kem =
        !mobile && previews && allowsSealedPreviews(config) && !covered()
          ? await previewKey(device.id).catch(() => undefined)
          : undefined
      const request = mobile
        ? operation(ops.register_mobile_push, {
            body: {
              ...choice,
              previews: false,
              ...(await mobileSubscription(device.id, config.mobile)),
            },
          })
        : operation(ops.register_push_subscription, {
            body: {
              ...choice,
              label: 'Web browser',
              ...(await browserPushSubscription(device.id, config.public_key!)),
              ...(kem && !covered() ? { previews: true, kem } : { previews: false }),
            },
          })
      if (!signedIn()) {
        if (fresh) await stopDevicePush(device.id)
        return
      }
      await sendTo(account, request)
      if (signedIn()) {
        await writePushDisplay(device.id, !!kem, covered(), sound)
        if (signedIn()) save({ enabled: true, removing: false, dismissed: true, previews, sound })
        else if (fresh) await stopDevicePush(device.id)
      } else if (fresh) await stopDevicePush(device.id)
    } catch (e) {
      if (fresh) await stopDevicePush(device.id)
      throw e
    }
  })
}

// Only switch to a conversation the notifying account can open. The URL from the
// operating system never supplies an account name or an instance address.
export function resolvePushLaunch(hash: string) {
  const launch = new URLSearchParams(hash.slice(1))
  const id = launch.get('push-device')
  if (!id || !deviceHandle.test(id)) return null
  const path = launch.get('to') ?? '/'
  const parsed = parseAccountPath(path)
  if (!parsed || parsed.owner || path.includes('?') || path.includes('#')) return null
  const view = parsePath(path)
  const local =
    view?.kind === 'message'
      ? messagePath(view)
      : view?.kind === 'channel' || view?.kind === 'dm'
        ? viewPath(view)
        : path === '/'
          ? '/'
          : null
  if (!local) return null
  for (const { origin, accounts } of client.book.getState().instances) {
    for (const { username } of accounts) {
      const device = devicePush.read(origin, username)
      if (!device?.enabled || device.id !== id) continue
      const owner = heldLinkSession(origin, username)
      return owner && { owner, path: accountPath(local, { host: owner.conn.host, username }) }
    }
  }
  return null
}
