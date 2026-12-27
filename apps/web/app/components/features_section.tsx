'use client'

import { useMemo, useState, type ReactNode } from 'react'
import { SlidersHorizontal } from 'lucide-react'
import { useAccount } from '../lib/client/react'
import { useStore } from '../lib/store'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import {
  channelFeatures,
  features as featuresFeature,
  type FeatureRow,
  type PlaceFeatures,
} from '../lib/place/features'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { HostedServer, type P2pRoom, type Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { notAName } from '../lib/names'
import { Stack, Surface } from './layout'
import { ChannelPostingPanel } from './channel_intake'
import { MeshServerSetting } from './mesh_server'
import { PageGroups, PageRow } from './settings_page'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Dialog, FieldError, PanelHeader, Sheet } from './ui'
import { featureRowId } from '../lib/server_settings_sections'

function Line({ children }: { children: string }) {
  return (
    <SettingNotes>
      <p className="text-xs text-on-surface-variant">{children}</p>
    </SettingNotes>
  )
}

function Switch({
  here,
  row,
  editable,
}: {
  here: PlaceFeatures
  row: FeatureRow
  editable: boolean
}) {
  const [error, setError] = useState<string | null>(null)
  return (
    <PageRow id={featureRowId(row.key)}>
      <div data-feature={row.key}>
        <SettingSwitch
          label={notAName(row.label)}
          hint={notAName(row.line)}
          value={row.on}
          disabled={!editable || row.above !== null}
          onChange={on => {
            setError(null)
            void here.set(row.key, on).then(setError)
          }}
        />
        {row.above !== null && <Line>{row.above}</Line>}
        {row.off !== null && <Line>{row.off}</Line>}
        <FieldError message={error} />
      </div>
    </PageRow>
  )
}

function Page({ here }: { here: PlaceFeatures & { page: NonNullable<PlaceFeatures['page']> } }) {
  const page = useLive(here.page)
  if (!page.ready) return null
  return (
    <Stack gap="xl" data-features-section>
      {!page.editable && <p className="text-sm text-on-surface-variant">{page.locked}</p>}
      <PageGroups
        groups={page.groups.map(g => ({
          key: g.key,
          label: g.label,
          body: g.rows.map(row => (
            <Switch key={row.key} here={here} row={row} editable={page.editable} />
          )),
        }))}
      />
    </Stack>
  )
}

// The features a server or a room turns on or off for everyone in it, by group. A feature off
// above it (on the site) shows off with the reason, and cannot change here.
export function FeaturesSection({ place }: { place: Place }) {
  const here = featureAt(featuresFeature, place)
  if (isUnsupported(here) || here.page === null) return null
  return (
    <>
      <Page here={{ ...here, page: here.page }} />
      {place.kind === 'hostedServer' && <MeshServerSetting key={place.id} place={place} />}
    </>
  )
}

function ChannelSheet({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  return (
    <Sheet onClose={onClose} aria-label="Channel features" height="list" scroll>
      <PanelHeader
        icon={SlidersHorizontal}
        title="Channel features"
        closeTitle="Close"
        onClose={onClose}
      />
      <Surface tone="plain" radius="none" pad="md">
        {children}
      </Surface>
    </Sheet>
  )
}

export function ChannelFeaturesDialog({
  place,
  channel,
  onClose,
}: {
  place: HostedServer | P2pRoom
  channel: string
  onClose: () => void
}) {
  const here = useMemo(() => channelFeatures(place, channel), [place, channel])
  const touch = useMedia(COARSE_QUERY)
  if (!here.page) return null
  const page = (
    <Stack gap="lg">
      <ChannelPostingPanel place={place} channel={channel} />
      <Page here={{ ...here, page: here.page }} />
    </Stack>
  )
  return touch ? (
    <ChannelSheet onClose={onClose}>{page}</ChannelSheet>
  ) : (
    <Dialog title="Channel features" onClose={onClose}>
      {page}
    </Dialog>
  )
}

export function HostedChannelFeatures() {
  const account = useAccount()
  const dialog = useStore(s =>
    s.activeDialog?.kind === 'channel_features' ? s.activeDialog : null
  )
  const close = useStore(s => s.closeDialog)
  return (
    dialog && (
      <ChannelFeaturesDialog
        place={HostedServer.open(account, dialog.server)}
        channel={String(dialog.channel)}
        onClose={
          dialog.fromSettings
            ? () =>
                account.store.getState().openDialog({
                  kind: 'server_settings',
                  server: dialog.server,
                  section: 'channels',
                })
            : close
        }
      />
    )
  )
}
