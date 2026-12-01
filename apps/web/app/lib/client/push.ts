import { statusOf } from '../api_errors'
import { notifications } from '../platform'
import { ops } from '../api/gen'
import { operation, sendTo } from '../asks'
import { accountPath, messagePath, parseAccountPath, parsePath, viewPath } from '../view'
import {
  browserPushSubscription,
  deviceHandle,
  devicePush,
  newPushDevice,
  savePushDevice,
  stopBrowserPush,
  writePushDisplay,
  type PushDevice,
} from '../push_device'
import { client } from './client'
import { heldLinkSession } from './instance_links'
import type { AccountSession } from './session'

export const pushConfig = (signal?: AbortSignal) => operation(ops.push_config, { signal })

const localLocks = new Map<string, Promise<unknown>>()
function serial<T>(key: string, perform: () => Promise<T>): Promise<T> {
  if (navigator.locks) return navigator.locks.request(key, perform)
  const run = (localLocks.get(key) ?? Promise.resolve()).then(perform, perform)
  localLocks.set(key, run)
  return run.finally(() => {
    if (localLocks.get(key) === run) localLocks.delete(key)
  })
}

type DeviceAction =
  | { kind: 'enable' | 'disable' | 'dismiss' | 'invite' | 'resume' }
  | { kind: 'previews' | 'sound'; value: boolean }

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
  return serial(devicePush.key(origin, username), async () => {
    if (!signedIn()) return
    const previous = devicePush.read(origin, username)
    if (action.kind === 'resume' && !previous?.enabled && !previous?.removing) return
    const device = previous ?? newPushDevice()
    if ((action.kind === 'sound' || action.kind === 'previews') && !device.enabled) return
    const save = (update: Partial<PushDevice>) =>
      savePushDevice(origin, username, { ...device, ...update })
    if (action.kind === 'dismiss') return save({ dismissed: true })
    if (action.kind === 'invite') return save({ dismissed: false })

    async function unregister() {
      if (!signedIn()) return
      await Promise.all([
        stopBrowserPush(device.id),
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
    const previews = action.kind === 'previews' ? action.value : device.previews
    const sound = action.kind === 'sound' ? action.value : device.sound
    const covered = () => account.store.getState().streamer
    // Apply a stricter local choice even when the site is offline or an old delivery is in flight.
    await writePushDisplay(
      device.id,
      device.enabled && device.previews && previews,
      covered(),
      sound
    )
    if (!signedIn()) return
    const config = await sendTo(account, pushConfig())
    if (!signedIn()) return
    if (!config.enabled || !config.public_key)
      throw new Error('Your site has turned off background notifications.')
    if (notifications().permission() !== 'granted')
      throw new Error('Allow notifications in your browser’s site settings to enable them here.')
    // Save the handle before asking the browser for an external subscription.
    if (!previous) save({})
    const fresh = !device.enabled
    try {
      const subscription = await browserPushSubscription(device.id, config.public_key)
      if (!signedIn()) {
        if (fresh) await stopBrowserPush(device.id)
        return
      }
      await sendTo(
        account,
        operation(ops.register_push_subscription, {
          body: {
            device: device.id,
            label: 'Web browser',
            ...subscription,
            previews: previews && config.previews_allowed && !covered(),
            sound,
          },
        })
      )
      if (signedIn()) {
        await writePushDisplay(device.id, previews && config.previews_allowed, covered(), sound)
        if (signedIn()) save({ enabled: true, removing: false, dismissed: true, previews, sound })
        else if (fresh) await stopBrowserPush(device.id)
      } else if (fresh) await stopBrowserPush(device.id)
    } catch (e) {
      if (fresh) await stopBrowserPush(device.id)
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
