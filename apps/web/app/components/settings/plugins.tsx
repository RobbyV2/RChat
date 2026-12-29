'use client'

import { useStore } from '../../lib/client/react'
import { policyOf } from '../../lib/policy'
import { useState } from 'react'
import { PluginList } from './plugin_list'
import { buildSourcePlugin, sourcePluginFileName } from '../../lib/plugins/build/source'
import { Button, TextArea, TextField } from '../controls'
import { PageHeading, PageRow } from '../settings_page'
import { Grid, Inset, Stack, Surface } from '../layout'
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
    <Surface tone="low" pad="md" inset="ends" radius="lg" gap="sm" look="wrap-anywhere">
      <Inset pad="md" inset="sides" gap="sm" look="@container">
        <Stack gap="2xs">
          <strong>Build a plugin</strong>
          <span className="text-sm text-on-surface-variant">
            Review the worker source in this editor, then export a package for the normal plugin
            installer. The browser builder does not execute source while building.
          </span>
        </Stack>
        <Grid cols={1} gap="sm" look="@xs:grid-cols-2 @2xl:grid-cols-4">
          <TextField label="Id" value={id} onChange={event => setId(event.target.value)} />
          <TextField label="Name" value={name} onChange={event => setName(event.target.value)} />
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
        </Grid>
        <TextArea
          label="JavaScript worker source"
          value={worker}
          onChange={event => setWorker(event.target.value)}
          code
          resize="y"
          rows={12}
        />
        {error && (
          <p role="alert" className="text-sm text-error">
            {error}
          </p>
        )}
        <Button variant="filled" place="self-start" onClick={build}>
          Export JavaScript plugin
        </Button>
      </Inset>
      <RustSourceBuilder details={{ id, name, version, license }} download={downloadPackage} />
    </Surface>
  )
}

export function PluginManagerSection() {
  const blocked = useStore(s => policyOf(s)?.values.plugins === false)
  return (
    <PageRow id="user_plugins">
      <Stack gap="sm" look="wrap-anywhere">
        <PageHeading>Plugins</PageHeading>
        <Inset pad="md" inset="sides" gap="xs" text="sm" ink="muted">
          {blocked && (
            <p>
              Plugins are off for your account. You can still disable or remove them from this
              device.
            </p>
          )}
          <p>
            Review installed plugins and pause one immediately. Plugin permissions stay on this
            device and are never included in config exports.
          </p>
        </Inset>
        <PluginList blocked={blocked} />
        {!blocked && <SourceBuilder />}
      </Stack>
    </PageRow>
  )
}
