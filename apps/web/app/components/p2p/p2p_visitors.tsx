'use client'
import { useState } from 'react'
import { useAccount } from '../../lib/client/react'
import { useP2p, useP2pApp, withP2pIdentity } from '../../lib/client/p2p_react'
import { copyText } from '../../lib/clipboard'
import { instanceAddress } from '../../lib/names'
import { NO_BRIDGE_TEXT } from '../../lib/p2p/app/bridge'
import {
  NOT_PUBLISHED_TEXT,
  PUBLISH_WARNING,
  VISITORS_READ_LABEL,
  visitorsMembersLine,
  visitorsReadLine,
} from '../../lib/p2p/bridge_label'
import { useStore } from '../../lib/store'
import type { ServerView } from '../../lib/p2p/server'
import { P } from '../../lib/p2p/state'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { ServerVisibilityField } from '../server_visibility_field'
import { P2pRoom } from '../../lib/place/place'
import { WidgetSettings } from '../widget_settings'
import { SettingSwitch } from '../settings_fields'
import { GuestChatSwitch, GuestVoiceSwitch } from '../guest_switches'
import { FieldError } from '../ui'

const manages = (v: ServerView) => v.me === 'join' && (v.perms & P.ManageServer) !== 0

const Note = ({ children }: { children: React.ReactNode }) => (
  <p className="text-xs text-on-surface-variant">{children}</p>
)

// Guests and frames of a P2P server: whether it is published on this site through the site's
// bridge. Publishing alone opens nothing to guests.
function VisitorsBody({ v }: { v: ServerView }) {
  const app = useP2pApp()!
  const account = useAccount()
  const bridge = useP2p(s => s.bridge)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const siteReads = useStore(s => s.settings.public_reading !== false)
  const siteChat = useStore(s => s.settings.guests_enabled && s.settings.guest_chat_enabled)
  const siteVoice = useStore(s => s.settings.guests_enabled && s.settings.guest_voice_enabled)
  const edit = manages(v)
  const published = bridge !== null && v.bridgesIn.includes(bridge.ik)
  const act = (run: () => Promise<string | null>) => {
    if (busy) return
    setBusy(true)
    void run()
      .then(setError, () => setError(NO_BRIDGE_TEXT))
      .finally(() => setBusy(false))
  }
  const copy = () =>
    act(async () => {
      const link = await app.p2pBridge.publicLink(v.id)
      if (!link) return NOT_PUBLISHED_TEXT
      await copyText(link, 'Copied', account)
      return null
    })
  return (
    <Stack gap="md" data-p2p-visitors>
      <Stack gap="2xs">
        <p className="text-sm">
          {bridge ? (
            <>
              Publish on <Name of={instanceAddress(bridge.host)} />
            </>
          ) : (
            'Publish on this site'
          )}
        </p>
        <Note>{PUBLISH_WARNING}</Note>
        <Note>Publishing alone opens nothing to guests.</Note>
      </Stack>
      {bridge === null ? (
        <Note>{NO_BRIDGE_TEXT}</Note>
      ) : published ? (
        <Row gap="sm" wrap>
          <Button variant="tonal" disabled={busy} onClick={copy}>
            Copy public link
          </Button>
          {edit && (
            <Button
              variant="danger"
              disabled={busy}
              onClick={() => act(() => app.p2pBridge.unpublish(v.id))}
            >
              Stop publishing
            </Button>
          )}
        </Row>
      ) : (
        <Row gap="sm" wrap>
          <Button
            variant="filled"
            disabled={busy || !edit || bridge.full}
            busy={busy}
            onClick={() => act(() => app.p2pBridge.publish(v.id))}
          >
            Publish
          </Button>
        </Row>
      )}
      {bridge?.full && !published && <Note>The bridge on this site is full.</Note>}
      {published && (
        <div data-visitors-read>
          <SettingSwitch
            label={VISITORS_READ_LABEL}
            hint={visitorsReadLine(v.visitors.read, siteReads)}
            value={v.visitors.read}
            disabled={busy || !edit || (!v.visitors.read && !siteReads)}
            onChange={read => act(() => app.p2pServer.setVisitors(v.id, { read }))}
          />
        </div>
      )}
      {published && (
        <div data-visitors-chat>
          <GuestChatSwitch
            on={v.visitors.chat}
            site={siteChat}
            disabled={busy || !edit || !v.visitors.read}
            onChange={chat => act(() => app.p2pServer.setVisitors(v.id, { chat }))}
          />
        </div>
      )}
      {published && (
        <div data-visitors-voice>
          <GuestVoiceSwitch
            on={v.visitors.voice}
            site={siteVoice === true}
            disabled={busy || !edit || !v.visitors.read}
            onChange={voice => act(() => app.p2pServer.setVisitors(v.id, { voice }))}
          />
        </div>
      )}
      {published && (
        <ServerVisibilityField
          visible={v.visitors.members}
          hint={visitorsMembersLine(v.visitors.members)}
          disabled={!edit}
          set={members => app.p2pServer.setVisitors(v.id, { members })}
        />
      )}
      {!edit && <Note>Only members with Manage server can change this.</Note>}
      {published && (
        <Stack gap="sm" data-visitors-frames>
          <p className="text-sm">Frames</p>
          <WidgetSettings place={P2pRoom.open(app, v.id)} />
        </Stack>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

export const P2pVisitorsSection = withP2pIdentity(VisitorsBody)
