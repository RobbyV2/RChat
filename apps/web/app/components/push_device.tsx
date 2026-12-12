'use client'
import { Banner, BannerAction } from './banner'
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { client } from '../lib/client/client'
import { known } from '../lib/asks'
import { anyLayerOpen, watchLayers } from '../lib/layer_focus'
import { allowsSealedPreviews, changePushDevice, pushConfig } from '../lib/client/push'
import {
  closeReadPush,
  devicePush,
  pushRevision,
  pushSyncError,
  recordPushSync,
  watchPushLocal,
} from '../lib/push_device'
import { pushSupported } from '../lib/platform/web_notifications'
import { installedPush, matchingMobile, nativePushShell } from '../lib/platform/mobile_push'
import { notifications } from '../lib/platform'
import { errorText } from '../lib/store'
import { LinkButton } from './controls'
import { Loaded, Refreshed, useAccountSource } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'
import { ViewActorTag } from './view_actor'

const onPermission = (changed: () => void) => notifications().onPermissionChange(changed)
const permission = () => notifications().permission()
const initialPermission = () => 'default' as const
const initialRevision = () => 0
function useMobileApplication() {
  const native = nativePushShell()
  const [app, setApp] = useState<Awaited<ReturnType<typeof installedPush>>>(null)
  useEffect(() => {
    if (!native) return
    let alive = true
    void installedPush().then(value => {
      if (alive) setApp(value)
    })
    return () => {
      alive = false
    }
  }, [native])
  return { native, app }
}

function useDevice() {
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const mark = account.lifetime.sessionMark()
  useSyncExternalStore(watchPushLocal, pushRevision, initialRevision)
  const device = username ? devicePush.read(account.conn.origin, username) : null
  const allowed = useSyncExternalStore(onPermission, permission, initialPermission)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const run = async (act: () => Promise<unknown>) => {
    if (pending.current) return
    setError(null)
    pending.current = true
    setBusy(true)
    try {
      await act()
    } catch (cause) {
      if (mark === account.lifetime.sessionMark()) setError(errorText(cause))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }
  return {
    account,
    device,
    allowed,
    error: error ?? (device && pushSyncError(device.id)),
    busy,
    run,
  }
}

export function PushBanner({ covered }: { covered: boolean }) {
  const { account, device, allowed, error, busy, run } = useDevice()
  const { native, app } = useMobileApplication()
  const shown = useSyncExternalStore(client.subscribe, client.shown, () => null)
  const streamer = useStore(s => s.streamer)
  const username = useStore(s => s.me?.username)
  const offered =
    !covered &&
    account === shown &&
    !device?.dismissed &&
    !device?.enabled &&
    allowed !== 'unsupported' &&
    (allowed !== 'denied' || !!error)
  const [config] = useAccountSource(
    signal => (offered ? pushConfig(signal) : known(null)),
    [offered]
  )
  const activeDevice = device?.enabled ? device.id : null
  useEffect(() => {
    if (!activeDevice) return
    let cancel: (() => void) | undefined
    const reconcile = () => {
      if (cancel) return
      cancel = account.time.after(300, () => {
        cancel = undefined
        if (account.store.getState().me?.username !== username) return
        void closeReadPush(activeDevice, account.store.getState().reads).catch(cause =>
          recordPushSync(activeDevice, errorText(cause))
        )
      })
    }
    const off = account.store.subscribe((s, previous) => {
      if (s.reads !== previous.reads && s.readsReady) reconcile()
    })
    if (account.store.getState().readsReady) reconcile()
    return () => {
      cancel?.()
      off()
    }
  }, [account, activeDevice, username])
  useEffect(() => {
    if (!pushSupported() || !username) return
    const resume = () => {
      const device = devicePush.read(account.conn.origin, username)
      if (!device?.enabled && !device?.removing) return
      void changePushDevice(account, { kind: 'resume' }).then(
        () => recordPushSync(device.id, null),
        cause => recordPushSync(device.id, errorText(cause))
      )
    }
    const changed = (event: MessageEvent) => {
      const device = devicePush.read(account.conn.origin, username)
      if (
        device?.enabled &&
        event.data?.kind === 'push-subscription-changed' &&
        event.data.device === device.id
      )
        resume()
    }
    resume()
    window.addEventListener('online', resume)
    window.addEventListener('rchat-native-push-renew', resume)
    if (!native) navigator.serviceWorker.addEventListener('message', changed)
    return () => {
      window.removeEventListener('online', resume)
      window.removeEventListener('rchat-native-push-renew', resume)
      if (!native) navigator.serviceWorker.removeEventListener('message', changed)
    }
  }, [account, username, streamer, native])
  // Menus and peer or admin panels can open outside this account's dialog state.
  // Keep the request and the notification listeners alive while they cover the offer.
  const layerOpen = useSyncExternalStore(watchLayers, anyLayerOpen, () => false)
  if (!offered || layerOpen) return null
  const enable = () =>
    run(async () => {
      const granted = allowed === 'granted' ? allowed : await notifications().requestPermission()
      if (granted !== 'granted')
        throw new Error(
          granted === 'denied'
            ? native
              ? 'Notifications are blocked in your phone’s app settings.'
              : 'Notifications are blocked in your browser’s site settings.'
            : 'Notification permission was not granted.'
        )
      await changePushDevice(account, { kind: 'enable' })
    })
  return (
    <Refreshed load={config} known={null} what="background notification settings">
      {site =>
        site?.enabled &&
        (native ? matchingMobile(app, site.mobile) : site.public_key) && (
          <Banner
            tone="neutral"
            data={{ 'data-push-offer': '' }}
            actor={<ViewActorTag />}
            actions={
              <>
                {allowed !== 'denied' && (
                  <BannerAction disabled={busy} onClick={enable}>
                    Enable notifications
                  </BannerAction>
                )}
                <BannerAction
                  disabled={busy}
                  onClick={() => run(() => changePushDevice(account, { kind: 'dismiss' }))}
                >
                  Dismiss
                </BannerAction>
              </>
            }
          >
            {error ?? 'Get notifications for this account when RChat is closed.'}
          </Banner>
        )
      }
    </Refreshed>
  )
}

export function DevicePushSettings() {
  const { native, app } = useMobileApplication()
  const { account, device, allowed, error, busy, run } = useDevice()
  const streamer = useStore(s => s.streamer)
  const [config] = useAccountSource(pushConfig, [])
  return (
    <section>
      <p className={sectionCls}>Background notifications</p>
      <Loaded load={config} what="background notification settings">
        {site => (
          <>
            <SettingSwitch
              label="Receive on this device"
              hint="Receive notifications for this account when RChat is closed."
              value={!!device?.enabled && allowed === 'granted' && site.enabled}
              disabled={
                busy ||
                (!device?.enabled &&
                  (!site.enabled ||
                    allowed === 'denied' ||
                    (native && !matchingMobile(app, site.mobile))))
              }
              onChange={() =>
                run(async () => {
                  if (device?.enabled || device?.removing)
                    await changePushDevice(account, { kind: 'disable' })
                  else {
                    await changePushDevice(account, { kind: 'invite' })
                    account.store.getState().closeDialog()
                  }
                })
              }
            />
            {device?.enabled && (
              <>
                <SettingSwitch
                  label="Message previews"
                  value={device.previews && allowsSealedPreviews(site) && !streamer && !native}
                  disabled={
                    busy || !allowsSealedPreviews(site) || !site.enabled || streamer || native
                  }
                  onChange={value =>
                    run(() => changePushDevice(account, { kind: 'previews', value }))
                  }
                />
                <SettingSwitch
                  label="Notification sound"
                  value={device.sound}
                  disabled={busy || !site.enabled}
                  onChange={value => run(() => changePushDevice(account, { kind: 'sound', value }))}
                />
              </>
            )}
            <SettingNotes>
              {!site.enabled && (
                <p className="text-xs text-on-surface-variant">
                  Your site has turned off background notifications.
                </p>
              )}
              {site.enabled && native && !matchingMobile(app, site.mobile) && (
                <p className="text-xs text-on-surface-variant">
                  This site has not enabled notifications for the installed mobile app.
                </p>
              )}
              {allowed === 'denied' && (
                <p className="text-xs text-on-surface-variant">
                  {native
                    ? 'Allow notifications in your phone’s app settings.'
                    : 'Allow notifications in your browser’s site settings to receive them here.'}
                </p>
              )}
              {device?.enabled && (!allowsSealedPreviews(site) || streamer || native) && (
                <p className="text-xs text-on-surface-variant">
                  {native
                    ? 'The app shows notifications without message text.'
                    : streamer
                      ? 'Streamer mode hides previews.'
                      : site.previews_allowed
                        ? 'This site does not support sealed message previews.'
                        : 'Your site has turned off message previews.'}
                </p>
              )}
              {error && (
                <p role="alert" className="text-xs text-error">
                  {error}
                </p>
              )}
              {error && device?.enabled && (
                <LinkButton
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      await changePushDevice(account, { kind: 'resume' })
                      recordPushSync(device.id, null)
                    })
                  }
                >
                  Retry connection
                </LinkButton>
              )}
              {device?.removing && (
                <LinkButton
                  disabled={busy}
                  onClick={() => run(() => changePushDevice(account, { kind: 'disable' }))}
                >
                  Retry removal
                </LinkButton>
              )}
            </SettingNotes>
          </>
        )}
      </Loaded>
    </section>
  )
}
