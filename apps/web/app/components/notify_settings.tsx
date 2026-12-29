'use client'
import { Name } from './name'
import { p2pName, personCalled, roomName, serverCalled } from '../lib/names'
import { Covered } from './covered'
import { useP2p } from '../lib/client/p2p_react'

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { errorText, useStore } from '../lib/store'
import { useAccount } from '../lib/client/react'
import { allowNotifications, notificationBlock } from '../lib/platform/notifications'
import { notifications, type NoticeHandle, type Permission } from '../lib/platform'
import { desktopInfo, inShell, watchTray } from '../lib/platform/desktop'
import { ruleSummary, type NotifyScope, type Rule } from '../lib/notify'

import { p2pOverride } from '../lib/p2p/alerts'
import { displayName } from '../lib/p2p/contacts'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { PageHeading } from './settings_page'
import { ROW_INSET } from '../lib/layout'
import { Button } from './controls'
import { Inset, Row, RowText, Stack } from './layout'
import { Masked } from './ui'
import { time } from '../lib/platform/time'
import { pushSupported } from '../lib/platform/web_notifications'
import dynamic from 'next/dynamic'

const DevicePushSettings = dynamic(() => import('./push_device').then(m => m.DevicePushSettings), {
  ssr: false,
})
const PushAccountSettings = dynamic(
  () => import('./push_account_settings').then(m => m.PushAccountSettings),
  { ssr: false }
)

interface Override {
  key: string
  scope: NotifyScope
  name: string
  hint?: string
  prefix?: string
  // Names you wrote (a server you created): never masked for you.
  own?: boolean
  rule: Rule
}

const subscribePermission = (cb: () => void) => notifications().onPermissionChange(cb)
const readPermission = () => notifications().permission()
const serverPermission = (): Permission => 'default'

// The OS can suppress a notification even when the shell reports permission.
// A click provides an end-to-end check without exposing any account details.
function TestNotification({ desktop }: { desktop: boolean }) {
  const [muted, setMuted] = useState(false)
  const [status, setStatus] = useState<string | null>(null)
  const test = useRef<NoticeHandle | null>(null)
  useEffect(() => {
    const stop =
      desktop &&
      watchTray(
        tray => setMuted(tray.muted),
        () => {}
      )
    return () => {
      if (stop) stop()
      test.current?.close()
    }
  }, [desktop])
  if (muted)
    return (
      <p role="status" className="text-xs text-on-surface-variant">
        Notifications are muted for all accounts. Turn off Mute notifications in Desktop settings.
      </p>
    )
  const send = () => {
    test.current?.close()
    test.current = notifications().show({
      title: 'RChat',
      body: 'Select this test notification to return to RChat.',
      tag: 'desktop-test',
      onClick: () => setStatus('Test notification opened.'),
    })
    setStatus(
      test.current
        ? 'If nothing appears, check your system notification settings and Do Not Disturb.'
        : 'Could not send a test notification.'
    )
  }
  return (
    <>
      <Button place="self-start" onClick={send}>
        Send test notification
      </Button>
      {status && (
        <p role="status" className="text-xs text-on-surface-variant">
          {status}
        </p>
      )}
    </>
  )
}

export function DesktopSwitch() {
  const account = useAccount()
  const on = useStore(s => s.notifyPrefs.desktop)
  const setDesktop = useStore(s => s.setDesktopNotify)
  const [error, setError] = useState<string | null>(null)
  const [asking, setAsking] = useState(false)
  const permission = useSyncExternalStore(subscribePermission, readPermission, serverPermission)
  const phone = !!notifications().reminder
  const desktop = inShell() && desktopInfo() !== null
  const blocked = notificationBlock(permission, phone || desktop)
  const toggle = async (next: boolean) => {
    setError(null)
    if (!next) return setDesktop(false)
    const session = account.lifetime.sessionMark()
    setAsking(true)
    try {
      await allowNotifications(notifications(), phone || desktop)
      if (!session.aborted) setDesktop(true)
    } catch (cause) {
      if (!session.aborted) setError(errorText(cause))
    } finally {
      setAsking(false)
    }
  }
  const test = on && permission === 'granted' && !phone
  const problem = !blocked && permission !== 'granted' && error
  return (
    <>
      <SettingSwitch
        label={phone ? 'Device notifications' : 'Desktop notifications'}
        value={on}
        disabled={asking || (!!blocked && !on)}
        hint={
          blocked ??
          (phone
            ? 'Alerts while the app runs and reminders even when closed. Message text stays private.'
            : 'While RChat is in the background. Streamer mode hides names and messages.')
        }
        onChange={toggle}
      />
      {(problem || test) && (
        <SettingNotes>
          {problem && (
            <p role="alert" className="text-xs text-error">
              {problem}
            </p>
          )}
          {test && <TestNotification desktop={desktop} />}
        </SettingNotes>
      )}
    </>
  )
}

// What an override is for: a server, a room or a person by name, a channel by its own.
function OverrideName({ o }: { o: Override }) {
  switch (o.scope.kind) {
    case 'server':
      return <Name of={serverCalled(o.name, o.own)} />
    case 'dm':
      return <Name of={personCalled(o.name)} />
    case 'p2p':
      return <Name of={p2pName(o.name)} />
    case 'p2ps':
      return <Name of={roomName(o.name)} />
    case 'channel':
    case 'p2pc':
      return (
        <Covered what="channel">
          <Masked text={o.name} />
        </Covered>
      )
  }
}

function OverrideRow({ o, now }: { o: Override; now: number }) {
  const reset = useStore(s => s.resetNotify)
  return (
    <li className="rounded-xl hover:bg-surface-container">
      <Inset {...ROW_INSET}>
        <Row gap="sm" lineGap="2xs" wrap>
          <RowText
            layout="wrap"
            label={
              <span className="text-sm text-on-surface">
                {o.prefix}
                <OverrideName o={o} />
                {o.hint && (
                  <span className="text-on-surface-variant">
                    {' · '}
                    <Name of={o.scope.kind === 'p2pc' ? roomName(o.hint) : serverCalled(o.hint)} />
                  </span>
                )}
              </span>
            }
            line={ruleSummary(o.rule, now)}
          />
          <Button onClick={() => reset(o.scope)} place="ml-auto">
            Reset
          </Button>
        </Row>
      </Inset>
    </li>
  )
}

function Group({ title, list, now }: { title: string; list: Override[]; now: number }) {
  if (!list.length) return null
  return (
    <Stack gap="none">
      <SettingNotes>
        <p className="text-xs font-medium text-on-surface-variant">{title}</p>
      </SettingNotes>
      <Stack as="ul" gap="none">
        {list.map(o => (
          <OverrideRow key={o.key} o={o} now={now} />
        ))}
      </Stack>
    </Stack>
  )
}

const useOverrides = () => {
  const prefs = useStore(s => s.notifyPrefs)
  const me = useStore(s => s.me)
  const servers = useStore(s => s.servers)
  const guestNames = useStore(s => s.guestNames)
  const dms = useStore(s => s.dms)
  const serverName = (name: string) =>
    servers[name]?.display_name ??
    me?.servers.find(x => x.name === name)?.display_name ??
    guestNames[name] ??
    name
  const channelOf = (id: number) => {
    for (const detail of Object.values(servers)) {
      const c = detail.channels.find(x => x.id === id)
      if (c) return { name: c.name, server: detail.display_name }
    }
    return null
  }
  const serverList: Override[] = Object.entries(prefs.servers).map(([name, rule]) => ({
    key: `s:${name}`,
    scope: { kind: 'server', name },
    name: serverName(name),
    own: !!me && me.servers.find(x => x.name === name)?.creator === me.username,
    rule,
  }))
  const channelList: Override[] = Object.entries(prefs.channels).map(([id, rule]) => {
    const c = channelOf(Number(id))
    return {
      key: `c:${id}`,
      scope: { kind: 'channel', id: Number(id), server: null },
      prefix: c ? '#' : undefined,
      name: c ? c.name : `Channel ${id}`,
      hint: c?.server,
      rule,
    }
  })
  const dmList: Override[] = Object.entries(prefs.dms).map(([id, rule]) => {
    const dm = dms.find(d => d.id === Number(id))
    return {
      key: `d:${id}`,
      scope: { kind: 'dm', id: Number(id) },
      name: dm ? dm.other.display_name : `DM ${id}`,
      rule,
    }
  })
  const p2pRooms = useP2p(s => s.rooms)
  const contacts = useP2p(s => s.contacts)
  const p2pServers = useP2p(s => s.servers)
  // Set only while the instance has P2P on for this account.
  const p2pOn = useP2p(s => s.account !== null)
  const dmName = (room: string) => {
    const c = contacts.find(x => x.ik === p2pRooms[room]?.peer)
    return c ? displayName(c) : null
  }
  const p2pList: Override[] = Object.entries(p2pOn ? prefs.p2p : {}).map(([key, rule]) => ({
    key: `p:${key}`,
    ...p2pOverride(key, p2pServers, dmName),
    rule,
  }))
  return { serverList, channelList, dmList, p2pList }
}

export function NotificationsSection() {
  const resetAll = useStore(s => s.resetAllNotify)
  const push = useStore(s => !!s.me && !s.guest && !!s.instance?.features?.web_push)
  const { serverList, channelList, dmList, p2pList } = useOverrides()
  const any = serverList.length + channelList.length + dmList.length + p2pList.length > 0
  const now = time().now()
  return (
    <Stack gap="lg">
      <section>
        <PageHeading>This device</PageHeading>
        <DesktopSwitch />
        {push && pushSupported() && <DevicePushSettings />}
      </section>
      {push && <PushAccountSettings />}
      {any && (
        <section>
          <Inset pad={ROW_INSET.pad} inset="sides">
            <Row gap="sm" lineGap="2xs" wrap justify="between">
              <h2 className="text-sm font-medium wrap-anywhere text-on-surface">Custom settings</h2>
              <Button place="ml-auto" onClick={resetAll}>
                Reset all
              </Button>
            </Row>
          </Inset>
          <Stack gap="2xs">
            <Group title="Servers" list={serverList} now={now} />
            <Group title="Channels" list={channelList} now={now} />
            <Group title="DMs" list={dmList} now={now} />
            <Group title="P2P" list={p2pList} now={now} />
          </Stack>
        </section>
      )}
      {!any && (
        <SettingNotes>
          <p className="text-xs text-on-surface-variant">
            Right-click or long-press a server, channel or DM to mute it or change its alerts.
          </p>
        </SettingNotes>
      )}
    </Stack>
  )
}
