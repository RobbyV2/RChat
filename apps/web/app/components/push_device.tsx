'use client'
import { Row, Surface } from './layout'
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { client } from '../lib/client/client'
import { known } from '../lib/asks'
import { anyLayerOpen, watchLayers } from '../lib/layer_focus'
import {
  allowsSealedPreviews,
  changePushDevice,
  enableDevicePush,
  pushConfig,
} from '../lib/client/push'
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
import { notificationBlock } from '../lib/platform/notifications'
import { errorText } from '../lib/store'
import { Button, LinkButton } from './controls'
import { Loaded, Refreshed, useAccountSource } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'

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

// Reconcile existing subscriptions for every signed-in account, even while
// Home is unmounted or a different account owns the foreground.
export function PushSync() {
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const streamer = useStore(s => s.streamer)
  const native = nativePushShell()
  useSyncExternalStore(watchPushLocal, pushRevision, initialRevision)
  const device = username ? devicePush.read(account.conn.origin, username) : null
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
  return null
}

// Optional setup belongs to the Inbox card. Never cover the current task
// with a permission prompt, and request OS access only from the button.
export function PushOffer() {
  const { account, device, allowed, error, busy, run } = useDevice()
  const { native, app } = useMobileApplication()
  const shown = useSyncExternalStore(client.subscribe, client.shown, () => null)
  const covered = useStore(s => !!s.error || !!s.toast || !!s.activeDialog)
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
  const layerOpen = useSyncExternalStore(watchLayers, anyLayerOpen, () => false)
  if (!offered || layerOpen) return null
  return (
    <Refreshed load={config} known={null} what="background notification settings">
      {site =>
        site?.enabled &&
        (native ? matchingMobile(app, site.mobile) : site.public_key) && (
          <Surface
            role="group"
            aria-label="Background notifications"
            data-push-offer=""
            pad="none"
            tone="high"
            fit
          >
            <Row gap="2xs" wrap>
              {allowed !== 'denied' && (
                <Button
                  title="Get notifications for this account when the app is closed"
                  busy={busy}
                  onClick={() => run(() => enableDevicePush(account))}
                >
                  Enable notifications
                </Button>
              )}
              <Button
                title="Hide this prompt for this account on this device. You can enable notifications in Settings."
                disabled={busy}
                onClick={() => run(() => changePushDevice(account, { kind: 'dismiss' }))}
              >
                Hide this prompt
              </Button>
            </Row>
            {error && (
              <span className="text-sm text-error" role="alert">
                {error}
              </span>
            )}
          </Surface>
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
  const blocked = notificationBlock(allowed, native)
  return (
    <Loaded load={config} what="background notification settings">
      {site => {
        const available =
          site.enabled && (native ? matchingMobile(app, site.mobile) : !!site.public_key)
        const enabled = !!device?.enabled
        const previews = !native && allowsSealedPreviews(site)
        return (
          <>
            <SettingSwitch
              label="Background notifications"
              hint={
                !site.enabled || (!native && !site.public_key)
                  ? 'Your site has turned off background notifications.'
                  : !available
                    ? 'This site does not support the installed mobile app.'
                    : (blocked ??
                      (native
                        ? 'Even when RChat is closed. Message text stays private.'
                        : 'Receive alerts for this account even when RChat is closed.'))
              }
              value={enabled}
              disabled={busy || device?.removing || (!enabled && (!available || !!blocked))}
              onChange={on =>
                run(() =>
                  on ? enableDevicePush(account) : changePushDevice(account, { kind: 'disable' })
                )
              }
            />
            {enabled && available && !blocked && (
              <>
                {previews && (
                  <SettingSwitch
                    label="Message previews"
                    hint={streamer ? 'Hidden in streamer mode.' : undefined}
                    value={device.previews && !streamer}
                    disabled={busy || streamer}
                    onChange={value =>
                      run(() => changePushDevice(account, { kind: 'previews', value }))
                    }
                  />
                )}
                <SettingSwitch
                  label="Notification sound"
                  value={device.sound}
                  disabled={busy}
                  onChange={value => run(() => changePushDevice(account, { kind: 'sound', value }))}
                />
              </>
            )}
            {(error || device?.removing) && (
              <SettingNotes>
                {error && (
                  <p role="alert" className="text-xs text-error">
                    {error}
                  </p>
                )}
                {device?.removing ? (
                  <LinkButton
                    disabled={busy}
                    onClick={() => run(() => changePushDevice(account, { kind: 'disable' }))}
                  >
                    Retry removal
                  </LinkButton>
                ) : (
                  enabled &&
                  !blocked &&
                  available && (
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
                  )
                )}
              </SettingNotes>
            )}
          </>
        )
      }}
    </Loaded>
  )
}
