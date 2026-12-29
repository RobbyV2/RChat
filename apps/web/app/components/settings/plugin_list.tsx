'use client'

import { useEffect, useMemo, useState } from 'react'
import { blobs, device } from '../../lib/platform'
import { pluginStore } from '../../lib/plugins/registry'
import type { InstalledPlugin } from '../../lib/plugins/store'
import { Button } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { SettingSwitch } from '../settings_fields'

export function PluginList({
  blocked,
  only,
  onChange,
}: {
  blocked: boolean
  only?: string
  onChange?: () => void
}) {
  const [retained, warn] = useState(false)
  const store = useMemo(
    () => pluginStore({ device: device(), archives: blobs(), onArchiveError: () => warn(true) }),
    []
  )
  const [, redraw] = useState(0)
  const [error, fail] = useState(false)
  useEffect(() => store.subscribe(() => redraw(value => value + 1)), [store])
  const plugins = store.list().filter(plugin => only === undefined || plugin.id === only)

  function change(plugin: InstalledPlugin, enabled?: boolean) {
    const current = store.get(plugin.id)
    const saved =
      current?.hash === plugin.hash &&
      current.archiveId === plugin.archiveId &&
      current.installedAt === plugin.installedAt &&
      (enabled === undefined
        ? store.remove(plugin.id, plugin)
        : store.setEnabled(plugin.id, enabled))
    fail(!saved)
    onChange?.()
  }

  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Inset pad="md" inset="sides" gap="xs" text="sm" look="empty:hidden">
        {retained && (
          <p role="alert">The plugin was removed, but its package file could not be deleted.</p>
        )}
        {error && (
          <p role="alert">
            Could not change this installation. Check the current version and device storage.
          </p>
        )}
        {!plugins.length && <p>No plugins are installed.</p>}
      </Inset>
      {plugins.map(plugin => (
        <Surface key={plugin.id} tone="low" pad="md" inset="ends" radius="lg" gap="xs">
          <Inset pad="md" inset="sides">
            <Row gap="sm" wrap>
              <Stack gap="2xs" place="grow basis-40">
                <strong>{plugin.id}</strong>
                <span className="text-sm text-on-surface-variant">
                  Version {plugin.version} · {plugin.source ?? 'Local package'}
                </span>
                <span className="text-xs text-on-surface-variant">
                  Package {plugin.hash.slice(0, 16)}…
                </span>
              </Stack>
              <Button variant="tonal" onClick={() => change(plugin)}>
                Remove
              </Button>
            </Row>
          </Inset>
          <SettingSwitch
            label="Enable plugin"
            value={plugin.enabled}
            disabled={blocked && !plugin.enabled}
            onChange={enabled => change(plugin, enabled)}
            hint="Disabled plugins keep their files and permissions but do not run."
          />
        </Surface>
      ))}
    </Stack>
  )
}
