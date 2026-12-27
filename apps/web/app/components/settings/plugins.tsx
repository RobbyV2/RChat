'use client'

import { useStore } from '../../lib/client/react'
import { policyOf } from '../../lib/policy'
import { useState } from 'react'
import { PluginList } from './plugin_list'
import { buildSourcePlugin, sourcePluginFileName } from '../../lib/plugins/build/source'
import { SettingRow } from '../settings_fields'
import { Button, TextArea, TextField } from '../controls'
import { PageHeading, PageRow } from '../settings_page'
import { Row, Stack, Surface } from '../layout'
import { RustSourceBuilder } from './plugin_rust'

function downloadPackage(bytes: Uint8Array, id: string, version: string) {
  const url = URL.createObjectURL(new Blob([bytes.slice()], { type: 'application/zip' }))
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.download = sourcePluginFileName(id, version)
  anchor.click()
  void Promise.resolve().then(() => URL.revokeObjectURL(url))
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
      downloadPackage(result.package, id, version)
      setError(null)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The source could not be built.')
    }
  }

  return (
    <Surface tone="low" pad="md" radius="lg">
      <Stack gap="md">
        <Stack gap="2xs">
          <strong>Build a plugin</strong>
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
            title="JavaScript worker source"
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
            Export JavaScript plugin
          </Button>
        </Row>
        <RustSourceBuilder details={{ id, name, version, license }} download={downloadPackage} />
      </Stack>
    </Surface>
  )
}

export function PluginManagerSection() {
  const blocked = useStore(s => policyOf(s)?.values.plugins === false)
  return (
    <Stack gap="xl">
      <PageRow id="user_plugins">
        <Stack gap="md">
          <PageHeading>Plugins</PageHeading>
          {blocked && (
            <p className="text-sm text-on-surface-variant">
              Plugins are off for your account. You can still disable or remove them from this
              device.
            </p>
          )}
          <p className="text-sm text-on-surface-variant">
            Review installed plugins and pause one immediately. Plugin permissions stay on this
            device and are never included in config exports.
          </p>
          <PluginList blocked={blocked} />
          {!blocked && <SourceBuilder />}
        </Stack>
      </PageRow>
    </Stack>
  )
}
