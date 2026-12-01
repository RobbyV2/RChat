'use client'
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { client } from '../lib/client/client'
import { known } from '../lib/asks'
import { changePushDevice, pushConfig } from '../lib/client/push'
import {
  closeReadPush,
  devicePush,
  pushRevision,
  pushSyncError,
  recordPushSync,
  watchPushLocal,
} from '../lib/push_device'
import { pushSupported } from '../lib/platform/web_notifications'
import { notifications } from '../lib/platform'
import { errorText } from '../lib/store'
import { bannerLook } from '../lib/controls'
import { LinkButton } from './controls'
import { Row } from './layout'
import { Loaded, Refreshed, useAccountSource } from './loaded'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'
import { ViewActorTag } from './view_actor'

const onPermission = (changed: () => void) => notifications().onPermissionChange(changed)
const permission = () => notifications().permission()
const initialPermission = () => 'default' as const
const initialRevision = () => 0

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
  const shown = useSyncExternalStore(client.subscribe, client.shown, () => null)
  const streamer = useStore(s => s.streamer)
  const username = useStore(s => s.me?.username)
  const offered =
    !covered &&
    account === shown &&
    !device?.dismissed &&
    !device?.enabled &&
    allowed !== 'unsupported'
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
    navigator.serviceWorker.addEventListener('message', changed)
    return () => {
      window.removeEventListener('online', resume)
      navigator.serviceWorker.removeEventListener('message', changed)
    }
  }, [account, username, streamer])
  if (!offered) return null
  const enable = () =>
    run(async () => {
      const granted = allowed === 'granted' ? allowed : await notifications().requestPermission()
      if (granted !== 'granted')
        throw new Error(
          granted === 'denied'
            ? 'Notifications are blocked in your browser’s site settings.'
            : 'Notification permission was not granted.'
        )
      await changePushDevice(account, { kind: 'enable' })
    })
  return (
    <Refreshed load={config} known={null} what="background notification settings">
      {site =>
        site?.enabled &&
        site.public_key && (
          <div
            role="status"
            className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
          >
            <Row gap="md" lineGap="2xs" wrap justify="center">
              <ViewActorTag />
              <span>
                {error ??
                  (allowed === 'denied'
                    ? 'Background notifications are blocked in your browser’s site settings.'
                    : 'Get notifications for this account when RChat is closed.')}
              </span>
              {allowed !== 'denied' && (
                <LinkButton tone="inherit" underlined disabled={busy} onClick={enable}>
                  Enable notifications
                </LinkButton>
              )}
              <LinkButton
                tone="inherit"
                underlined
                disabled={busy}
                onClick={() => run(() => changePushDevice(account, { kind: 'dismiss' }))}
              >
                Dismiss
              </LinkButton>
            </Row>
          </div>
        )
      }
    </Refreshed>
  )
}

export function DevicePushSettings() {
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
              disabled={busy || (!device?.enabled && (!site.enabled || allowed === 'denied'))}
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
                  value={device.previews && site.previews_allowed && !streamer}
                  disabled={busy || !site.previews_allowed || !site.enabled || streamer}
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
              {!site.enabled && <p>Your site has turned off background notifications.</p>}
              {allowed === 'denied' && (
                <p>Allow notifications in your browser’s site settings to receive them here.</p>
              )}
              {device?.enabled && (!site.previews_allowed || streamer) && (
                <p>
                  {streamer
                    ? 'Streamer mode hides previews.'
                    : 'Your site has turned off message previews.'}
                </p>
              )}
              {error && <p role="alert">{error}</p>}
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
