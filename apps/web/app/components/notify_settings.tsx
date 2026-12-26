'use client'
import { Name } from './name'
import { p2pName, personCalled, roomName, serverCalled } from '../lib/names'
import { Covered } from './covered'
import { useP2p } from '../lib/client/p2p_react'

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useStore } from '../lib/store'
import { notifications, type NoticeHandle, type Permission } from '../lib/platform'
import { desktopInfo, inShell, watchTray } from '../lib/platform/desktop'
import { ruleSummary, type NotifyScope, type Rule } from '../lib/notify'

import { p2pOverride } from '../lib/p2p/alerts'
import { displayName } from '../lib/p2p/contacts'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Masked, sectionCls } from './ui'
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
function DesktopTest() {
  const [muted, setMuted] = useState(false)
  const [status, setStatus] = useState<string | null>(null)
  const test = useRef<NoticeHandle | null>(null)
  useEffect(() => {
    const stop = watchTray(
      tray => setMuted(tray.muted),
      () => {}
    )
    return () => {
      stop()
      test.current?.close()
    }
  }, [])
  if (muted)
    return (
      <p role="status" className="text-xs text-on-surface-variant">
        Notifications are muted for all accounts. Turn off Mute notifications in Desktop settings.
      </p>
    )
  const send = () => {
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
  const on = useStore(s => s.notifyPrefs.desktop)
  const setDesktop = useStore(s => s.setDesktopNotify)
  const [help, setHelp] = useState<string | null>(null)
  const permission = useSyncExternalStore(subscribePermission, readPermission, serverPermission)
  const phone = !!notifications().reminder
  const desktop = inShell() && desktopInfo() !== null
  const blocked =
    phone || desktop
      ? 'Allow notifications in your device settings, then try again.'
      : "Notifications are blocked for this site. Allow them in your browser's site settings, then try again."

  const toggle = (next: boolean) => {
    setHelp(null)
    if (!next) {
      setDesktop(false)
      return
    }
    const now = notifications().permission()
    if (now === 'unsupported') {
      setHelp("This browser can't show desktop notifications.")
      return
    }
    if (now === 'granted') {
      setDesktop(true)
      return
    }
    if (now === 'denied') {
      setHelp(blocked)
      return
    }
    void notifications()
      .requestPermission()
      .then(p => {
        if (p === 'granted') setDesktop(true)
        else setHelp(p === 'denied' ? blocked : 'Permission was not granted.')
      })
  }

  return (
    <>
      <SettingSwitch
        label={phone ? 'Device notifications' : 'Desktop notifications'}
        value={on && permission === 'granted'}
        onChange={toggle}
      />
      <SettingNotes>
        {help && permission !== 'granted' ? (
          <p role="alert" className="text-xs text-error">
            {help}
          </p>
        ) : (
          <p className="text-xs text-on-surface-variant">
            {phone
              ? 'Shows alerts in the background. Reminders can arrive when the app is closed. Their notes stay in the app.'
              : desktop
                ? 'Shows alerts for this account while RChat is running in the background. Streamer mode hides names and message text.'
                : 'Shows a system notification for anything that would pop up here, while this tab is in the background. Streamer mode leaves out names and message text.'}
          </p>
        )}
        {desktop && permission === 'granted' && <DesktopTest />}
      </SettingNotes>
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
      <Surface pad="sm" inset="bar" tone="plain">
        <Row gap="md">
          <Stack as="span" gap="none" place="min-w-0 flex-1">
            <span className="truncate text-sm text-on-surface">
              {o.prefix}
              <OverrideName o={o} />
              {o.hint && (
                <span className="text-on-surface-variant">
                  {' · '}
                  <Name of={o.scope.kind === 'p2pc' ? roomName(o.hint) : serverCalled(o.hint)} />
                </span>
              )}
            </span>
            <span className="truncate text-xs text-on-surface-variant">
              {ruleSummary(o.rule, now)}
            </span>
          </Stack>
          <Button onClick={() => reset(o.scope)} place="shrink-0">
            Reset
          </Button>
        </Row>
      </Surface>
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
    <Stack gap="2xl">
      <section>
        <p className={sectionCls}>{notifications().reminder ? 'This device' : 'Desktop'}</p>
        <DesktopSwitch />
      </section>
      {push && pushSupported() && <DevicePushSettings />}
      {push && <PushAccountSettings />}
      <section>
        <Row gap="sm" justify="between">
          <p className={sectionCls}>Custom settings</p>
          {any && <Button onClick={resetAll}>Reset all</Button>}
        </Row>
        <SettingNotes gap="lg">
          <p className="text-xs text-on-surface-variant">
            Servers notify you for @mentions, replies and reactions. DMs notify you for every
            message. Right-click or long-press a server, channel or DM to mute it or change this.
          </p>
          {!any && <p className="text-sm text-on-surface-variant">No custom settings yet.</p>}
        </SettingNotes>
        {any && (
          <Stack gap="2xs">
            <Group title="Servers" list={serverList} now={now} />
            <Group title="Channels" list={channelList} now={now} />
            <Group title="DMs" list={dmList} now={now} />
            <Group title="P2P" list={p2pList} now={now} />
          </Stack>
        )}
      </section>
    </Stack>
  )
}
