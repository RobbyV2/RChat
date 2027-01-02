'use client'

import { useState } from 'react'
import { offersBackups } from '../../lib/p2p/backup'
import { useP2pApp } from '../../lib/client/p2p_react'
import { useStore } from '../../lib/client/react'
import { avatarColorFor, avatarDraft } from '../../lib/identicon'
import { limitsOf } from '../../lib/instance_limits'
import { retentionText } from '../../lib/onboarding'
import { DEFAULT_THEME } from '../../lib/theme/defaults'
import { AvatarPicker } from '../avatar_picker'
import { Button } from '../controls'
import { ActionGrid, Stack } from '../layout'
import { DesktopSwitch } from '../notify_settings'
import { SettingSwitch } from '../settings_fields'

export function Where() {
  const retention = useStore(s => limitsOf(s.instance).media_retention_secs)
  const peer = useStore(s => s.settings.p2p)
  return (
    <Stack gap="md">
      <p>Join a server to talk in channels. For a private conversation, start a direct message.</p>
      <p>
        This site stores hosted conversations.
        {retention > 0 && <> It normally keeps uploads for {retentionText(retention)}.</>}
      </p>
      {peer && (
        <p>
          In a peer-to-peer (P2P) conversation, members keep copies on their devices. You need a
          connected member to catch up.
        </p>
      )}
    </Stack>
  )
}

export function Yours() {
  const me = useStore(s => s.me)
  const patch = useStore(s => s.patchMe)
  const theme = useStore(s => s.theme)
  const setTheme = useStore(s => s.setTheme)
  const [draft, setDraft] = useState(() => avatarDraft(me))
  const [saving, setSaving] = useState(false)
  if (!me) return null
  const current = avatarDraft(me)
  const changed =
    current.kind !== draft.kind ||
    current.color !== draft.color ||
    current.background !== draft.background
  const save = async () => {
    setSaving(true)
    try {
      await patch(
        draft.kind,
        avatarColorFor(draft.kind, draft.color, draft.background),
        me.banner_color
      )
    } finally {
      setSaving(false)
    }
  }
  return (
    <Stack gap="lg">
      <AvatarPicker
        username={me.username}
        {...draft}
        disabled={saving}
        onKind={kind => setDraft({ ...draft, kind })}
        onColor={color => setDraft({ ...draft, color })}
        onBackground={background => setDraft({ ...draft, background })}
      />
      {changed && (
        <Button onClick={() => void save()} disabled={saving}>
          Save avatar
        </Button>
      )}
      <SettingSwitch
        label="Light theme"
        value={theme === 'light'}
        onChange={light => setTheme(light ? 'light' : DEFAULT_THEME)}
      />
      <DesktopSwitch />
    </Stack>
  )
}

export function Start({ finish }: { finish(): void }) {
  const open = useStore(s => s.openDialog)
  const create = useStore(s => s.me?.can_create_servers)
  const peer = useStore(s => s.settings.p2p)
  const identity = useP2pApp()
  const backups = useStore(offersBackups)
  const enter = (tab: 'join' | 'create') => {
    finish()
    open({ kind: 'add_server', tab })
  }
  return (
    <Stack gap="lg">
      <p>Use an invite to meet up with friends, or come back to these choices from Home.</p>
      <ActionGrid label="Get started">
        <Button variant="tonal" onClick={() => enter('join')}>
          Join by invite
        </Button>
        {create && (
          <Button variant="tonal" onClick={() => enter('create')}>
            Create a server
          </Button>
        )}
        {peer && identity && (
          <Button
            variant="tonal"
            onClick={() => {
              finish()
              if (identity.useP2p.getState().enabled) identity.p2p.openHome()
              else identity.p2p.openDialog({ kind: 'enable' })
            }}
          >
            {identity.useP2p.getState().enabled ? 'Open P2P' : 'Set up P2P'}
          </Button>
        )}
        {backups && identity && (
          <Button
            variant="tonal"
            onClick={() => {
              finish()
              identity.p2p.openDialog({ kind: 'backups' })
            }}
          >
            Restore P2P
          </Button>
        )}
      </ActionGrid>
    </Stack>
  )
}
