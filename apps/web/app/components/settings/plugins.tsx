'use client'

import { useEffect, useMemo, useState } from 'react'
import { device } from '../../lib/platform'
import { createPluginStore, type InstalledPlugin } from '../../lib/plugins/store'
import { buildSourcePlugin, sourcePluginFileName } from '../../lib/plugins/build/source'
import { SettingRow, SettingSwitch } from '../settings_fields'
import { Button, TextArea, TextField } from '../controls'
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

function SourceBuilder() {
  const [id, setId] = useState('my-plugin')
  const [name, setName] = useState('My plugin')
  const [version, setVersion] = useState('0.1.0')
  const [license, setLicense] = useState('MIT')
  const [worker, setWorker] = useState(
    "import { definePlugin } from '@rchat/plugin'\n\nexport default definePlugin({\n  id: 'my-plugin',\n  name: 'My plugin',\n  version: '0.1.0',\n  activate: async ({ ui }) => {\n    await ui?.toast('My plugin is ready')\n  },\n})\n"
  )
  const [error, setError] = useState<string | null>(null)

  const build = () => {
    try {
      const result = buildSourcePlugin({ id, name, version, license, worker })
      const blob = new Blob([result.package.slice().buffer as ArrayBuffer], {
        type: 'application/zip',
      })
      const url = URL.createObjectURL(blob)
      const anchor = document.createElement('a')
      anchor.href = url
      anchor.download = sourcePluginFileName(id, version)
      anchor.click()
      void Promise.resolve().then(() => URL.revokeObjectURL(url))
      setError(null)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The source could not be built.')
    }
  }

  return (
    <Surface tone="low" pad="md" radius="lg">
      <Stack gap="md">
        <Stack gap="2xs">
          <strong>Build a JavaScript plugin</strong>
          <span className="text-sm text-on-surface-variant">
            Review the worker source in this editor, then export a package for the normal plugin
            installer. The browser builder does not execute source while building.
          </span>
        </Stack>
        <Stack gap="sm">
          <SettingRow
            title="Plugin details"
            control={
              <Row gap="sm" wrap>
                <TextField label="Id" value={id} onChange={event => setId(event.target.value)} />
                <TextField
                  label="Name"
                  value={name}
                  onChange={event => setName(event.target.value)}
                />
                <TextField
                  label="Version"
                  value={version}
                  onChange={event => setVersion(event.target.value)}
                />
                <TextField
                  label="License"
                  value={license}
                  onChange={event => setLicense(event.target.value)}
                />
              </Row>
            }
          />
          <SettingRow
            title="Worker source"
            control={
              <TextArea
                label="Worker source"
                labelShown={false}
                value={worker}
                onChange={event => setWorker(event.target.value)}
                code
                resize="y"
                rows={12}
              />
            }
          />
        </Stack>
        {error && <p className="text-sm text-error">{error}</p>}
        <Row gap="sm" wrap>
          <Button variant="filled" onClick={build}>
            Build and export
          </Button>
          <span className="text-xs text-on-surface-variant">
            Rust source builds need the optional toolchain.
          </span>
        </Row>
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
          <SourceBuilder />
        </Stack>
      </PageRow>
    </Stack>
  )
}
