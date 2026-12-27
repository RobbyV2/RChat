'use client'

import { useState } from 'react'
import { Command } from 'lucide-react'
import { fmtSize } from '../lib/bytes'
import { useApiDoc } from '../lib/api_console'
import { prefixesFor, usePalette, type IndexMode } from '../lib/palette'
import { noApi } from '../lib/palette_results'
import { usePaletteKey } from './palette'
import { FULL_MAX_BYTES } from '../lib/palette_index'
import { openPalette, usePaletteUi } from '../lib/palette_store'
import { useIndexStatus } from '../lib/palette_sync'
import { useStore } from '../lib/store'
import { useAccount } from '../lib/client/react'
import { client } from '../lib/client/client'
import { Button } from './controls'
import { Row, Stack, Grid } from './layout'
import { Choice, SettingNotes } from './settings_fields'
import { PageHeading, PageRow, useSettingsGuard, useSettingsLink } from './settings_page'

const MODES: { value: IndexMode; label: string }[] = [
  { value: 'off', label: 'Off' },
  { value: 'loaded', label: 'Loaded only' },
  { value: 'full', label: 'Full' },
]

const MODE_NOTE: Record<IndexMode, string> = {
  off: 'Nothing is indexed. The palette still finds servers, channels, people and commands.',
  loaded:
    'Messages and members you load are indexed in memory for this session only. Nothing is kept on this device.',
  full: `Also kept on this device until you log out, and filled in the background with recent messages of your servers and DMs, up to ${fmtSize(FULL_MAX_BYTES)}. Older messages you scrolled to drop out at the next refill, every 12 hours.`,
}

function PaletteGuide() {
  const account = useAccount()
  const key = usePaletteKey()
  const available = usePalette(s => !!s.open)
  const noConsole = useStore(noApi)
  const shortcuts = useSettingsLink('general', 'user_shortcuts')
  const guard = useSettingsGuard()
  const launch = (prefix = '') =>
    guard(() => {
      const state = account.store.getState()
      if (!client.canWritePage(account) || !usePalette.getState().open || state.confirm) return
      if (prefix && !prefixesFor(noApi(state)).some(p => p.prefix === prefix)) return
      if (state.activeDialog?.kind === 'settings') state.closeDialog()
      openPalette(prefix, account)
    })
  return (
    <PageRow id="user_palette">
      <section>
        <PageHeading>Find a command or place</PageHeading>
        <SettingNotes gap="md">
          <p className="text-sm text-on-surface-variant">
            Search by name or start with a prefix to narrow the results.
            {key && (
              <>
                {' '}
                Press <kbd className="font-medium text-on-surface">{key}</kbd> to open the palette.
              </>
            )}
          </p>
          <Row gap="sm" wrap>
            <Button
              size="md"
              variant="filled"
              icon={Command}
              disabled={!available}
              onClick={() => launch()}
            >
              Open command palette
            </Button>
            {shortcuts && (
              <Button onClick={shortcuts}>{key ? 'Change shortcut' : 'Set a shortcut'}</Button>
            )}
          </Row>
          <Row gap="xs" wrap role="group" aria-label="Start a palette search">
            {prefixesFor(noConsole).map(({ prefix, label }) => (
              <Button
                key={prefix}
                variant="tonal"
                disabled={!available}
                onClick={() => launch(prefix)}
              >
                <kbd className="font-mono">{prefix}</kbd>
                {label}
              </Button>
            ))}
          </Row>
        </SettingNotes>
      </section>
    </PageRow>
  )
}

// Settings > Command palette: the local index and the palette's local history.
export function PaletteSettingsSection() {
  const { apiDoc, indexer, palettePrefs, lifetime } = useAccount()
  const guest = useStore(s => s.guest)
  const noConsole = useStore(noApi)
  const wanted = usePaletteUi(s => s.prefs.index)
  const status = useIndexStatus()
  const used = usePaletteUi(s => Object.keys(s.prefs.used).length)
  const requests = useApiDoc(s => s.history.items.length)
  const [cleared, setCleared] = useState(false)
  const options = guest ? MODES.filter(m => m.value !== 'full') : MODES
  const shown = guest && wanted === 'full' ? 'loaded' : wanted

  const pick = (mode: IndexMode) => {
    palettePrefs.setIndexMode(mode)
    indexer.setIndexModeNow(mode)
    setCleared(false)
  }

  return (
    <Stack gap="2xl">
      <PaletteGuide />
      <PageRow id="user_palette_index">
        <section>
          <PageHeading>Search index</PageHeading>
          <SettingNotes gap="md">
            <Stack gap="sm">
              <Choice label="Index" value={shown} options={options} onChange={pick} />
              <p className="text-xs text-on-surface-variant">{MODE_NOTE[shown]}</p>
              <p className="text-xs text-on-surface-variant">
                Only what you can see is indexed. Leaving a server, losing access to a channel,
                deleted messages and blocked people are removed from it.
              </p>
              {guest && (
                <p className="text-xs text-on-surface-variant">Guests can index in memory only.</p>
              )}
            </Stack>
            <Stack gap="sm">
              <Grid
                data-index-size
                as="dl"
                cols="pair"
                gap="lg"
                lineGap="2xs"
                text="sm"
                ink="muted"
                look="wrap-anywhere tabular-nums"
              >
                <dt>Size</dt>
                <dd className="text-on-surface">{fmtSize(status.bytes)}</dd>
                <dt>Messages</dt>
                <dd className="text-on-surface">{status.messages}</dd>
                <dt>Members</dt>
                <dd className="text-on-surface">{status.docs - status.messages}</dd>
                {status.state === 'backfilling' && (
                  <>
                    <dt>Filling</dt>
                    <dd className="text-on-surface">
                      {status.done} of {status.total} conversations
                    </dd>
                  </>
                )}
                {status.state === 'loading' && (
                  <>
                    <dt>Status</dt>
                    <dd className="text-on-surface">Loading</dd>
                  </>
                )}
              </Grid>
              {shown !== 'off' && status.state === 'idle' && status.docs === 0 && (
                <p className="text-xs text-on-surface-variant">
                  No messages or members indexed yet. You can still search for commands and places.
                </p>
              )}
              {status.error && (
                <p role="alert" className="text-xs text-error">
                  {status.error}
                </p>
              )}
            </Stack>
            <Row gap="sm" wrap>
              <Button
                variant="danger"
                onClick={() =>
                  void indexer.clearIndex().then(lifetime.inSession(() => setCleared(true)))
                }
              >
                Clear index
              </Button>
              <span role="status" className="text-xs text-on-surface-variant">
                {cleared && 'Index cleared'}
              </span>
            </Row>
          </SettingNotes>
        </section>
      </PageRow>
      <PageRow id="user_palette_history">
        <section>
          <PageHeading>History</PageHeading>
          <SettingNotes>
            <p className="text-sm text-on-surface-variant">
              The palette shows frequently used commands first.
              {!noConsole && ' API request history excludes tokens and secret fields.'}
            </p>
            <p role="status" className="text-sm text-on-surface">
              {used === 0
                ? 'No recent commands'
                : `${used} recent ${used === 1 ? 'command' : 'commands'}`}
              {!noConsole &&
                (requests === 0
                  ? ' · No saved requests'
                  : ` · ${requests} saved ${requests === 1 ? 'request' : 'requests'}`)}
            </p>
            <Row gap="sm" wrap>
              <Button disabled={!used} onClick={palettePrefs.clearUsage}>
                Forget recent commands
              </Button>
              {!noConsole && (
                <Button disabled={!requests} onClick={apiDoc.clearApiHistory}>
                  Clear request history
                </Button>
              )}
            </Row>
          </SettingNotes>
        </section>
      </PageRow>
    </Stack>
  )
}
