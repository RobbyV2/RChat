'use client'

import { useEffect, useMemo, useState } from 'react'
import { device } from '../../lib/platform'
import { createPluginStore, type InstalledPlugin } from '../../lib/plugins/store'
import { SettingSwitch } from '../settings_fields'
import { Button } from '../controls'
import { PageHeading, PageRow } from '../settings_page'
import { Row, Stack, Surface } from '../layout'

const KEY = 'rchat.plugins.v1'

function PluginRow({ plugin, onChange }: { plugin: InstalledPlugin; onChange(): void }) {
  const store = useMemo(() => createPluginStore(device(), KEY), [])
  return (
    <Surface tone="low" pad="md" radius="lg">
      <Stack gap="sm">
        <Row gap="sm" align="center" wrap>
          <Stack gap="2xs" place="min-w-0 flex-1">
            <strong className="break-words">{plugin.id}</strong>
            <span className="text-sm text-on-surface-variant">
              Version {plugin.version} · {plugin.source ?? 'Local package'}
            </span>
          </Stack>
          <Button
            variant="tonal"
            onClick={() => {
              store.remove(plugin.id)
              onChange()
            }}
          >
            Remove
          </Button>
        </Row>
        <SettingSwitch
          label="Enable plugin"
          value={plugin.enabled}
          onChange={enabled => {
            store.setEnabled(plugin.id, enabled)
            onChange()
          }}
          hint="Disabled plugins keep their files and permissions but do not run."
        />
        <p className="text-xs text-on-surface-variant">Package {plugin.hash.slice(0, 16)}…</p>
      </Stack>
    </Surface>
  )
}

export function PluginManagerSection() {
  const store = useMemo(() => createPluginStore(device(), KEY), [])
  const [, redraw] = useState(0)
  useEffect(() => store.subscribe(() => redraw(value => value + 1)), [store])
  const plugins = store.list()
  return (
    <Stack gap="xl">
      <PageRow id="user_plugins">
        <Stack gap="md">
          <PageHeading>Plugins</PageHeading>
          <p className="text-sm text-on-surface-variant">
            Review installed plugins and pause one immediately. Plugin permissions stay on this
            device and are never included in config exports.
          </p>
          {plugins.length === 0 ? (
            <p className="text-sm text-on-surface-variant">
              No plugins are installed. Plugins loaded in developer mode appear here after you
              install their package.
            </p>
          ) : (
            <Stack gap="sm">
              {plugins.map(plugin => (
                <PluginRow
                  key={plugin.id}
                  plugin={plugin}
                  onChange={() => redraw(value => value + 1)}
                />
              ))}
            </Stack>
          )}
        </Stack>
      </PageRow>
    </Stack>
  )
}
