'use client'

import { useEffect, useMemo, useState } from 'react'
import { device } from '../../lib/platform'
import { PLUGIN_STORE_KEY } from '../../lib/plugins/registry'
import { createPluginStore, type InstalledPlugin } from '../../lib/plugins/store'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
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
  const store = useMemo(() => createPluginStore(device(), PLUGIN_STORE_KEY), [])
  const [, redraw] = useState(0)
  const [error, fail] = useState(false)
  useEffect(() => store.subscribe(() => redraw(value => value + 1)), [store])
  const plugins = store.list().filter(plugin => only === undefined || plugin.id === only)

  function change(plugin: InstalledPlugin, enabled?: boolean) {
    const current = store.get(plugin.id)
    const saved =
      current?.hash === plugin.hash &&
      current.installedAt === plugin.installedAt &&
      (enabled === undefined ? store.remove(plugin.id) : store.setEnabled(plugin.id, enabled))
    fail(!saved)
    onChange?.()
  }

  return (
    <Stack gap="sm">
      {error && (
        <p role="alert">
          Could not change this installation. Check the current version and device storage.
        </p>
      )}
      {!plugins.length && <p>No plugins are installed.</p>}
      {plugins.map(plugin => (
        <Surface key={plugin.id} tone="low" pad="md" radius="lg">
          <Stack gap="sm">
            <Row gap="sm" align="center" wrap>
              <Stack gap="2xs" place="min-w-0 flex-1">
                <strong className="break-words">{plugin.id}</strong>
                <span className="text-sm text-on-surface-variant">
                  Version {plugin.version} · {plugin.source ?? 'Local package'}
                </span>
              </Stack>
              <Button variant="tonal" onClick={() => change(plugin)}>
                Remove
              </Button>
            </Row>
            <SettingSwitch
              label="Enable plugin"
              value={plugin.enabled}
              disabled={blocked && !plugin.enabled}
              onChange={enabled => change(plugin, enabled)}
              hint="Disabled plugins keep their files and permissions but do not run."
            />
            <p className="text-xs text-on-surface-variant">Package {plugin.hash.slice(0, 16)}…</p>
          </Stack>
        </Surface>
      ))}
    </Stack>
  )
}
