'use client'

import { useState } from 'react'
import type { ServerPluginStatus } from '../../lib/api/gen'
import { ask, ops } from '../../lib/asks'
import { plural } from '../../lib/bytes'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { OperatorPanel, useOperatorAction } from './infrastructure'

export function ServerPluginRow({
  plugin,
  busy,
  change,
}: {
  plugin: ServerPluginStatus
  busy: boolean
  change: (on: boolean) => void
}) {
  const [confirm, setConfirm] = useState(false)
  const suspended = plugin.state === 'off_failures'
  // The operator's switch stays on during a suspension. Restarting the
  // handler is independent of changing that switch, even when it is pinned.
  const recover = plugin.on && (suspended || plugin.alerting || plugin.rebuilds > 0)
  return (
    <Surface pad="md" gap="sm" tone="low" radius="lg" look="wrap-anywhere">
      <Row gap="sm" wrap justify="between">
        <h3 className="font-medium">
          {plugin.name}
          {plugin.version && ' · ' + plugin.version}
        </h3>
        <span>{suspended ? 'Suspended' : plugin.on ? 'On' : 'Off'}</span>
      </Row>
      <p className="text-sm">{plugin.description}</p>
      {suspended ? (
        <p role="alert">
          This plugin stopped running after repeated failures. Its switch is still on.
        </p>
      ) : plugin.on && plugin.alerting ? (
        <p role="alert">
          This plugin has reported repeated failures.{' '}
          {plugin.fails_closed
            ? 'Affected actions are blocked when the plugin fails.'
            : 'Its rules may not apply when it fails.'}
        </p>
      ) : null}
      <details>
        <summary className="cursor-pointer min-h-11 leading-11 text-sm font-medium">
          Build and health
        </summary>
        <Stack gap="xs">
          <p>
            {plugin.id} · {plugin.kind}
            {plugin.tier && ' · ' + plugin.tier}
          </p>
          {plugin.source && <p>{plugin.source}</p>}
          <p>
            {plugin.fails_closed
              ? 'Stops affected actions on a failure.'
              : 'Allows affected actions on a failure.'}
          </p>
          <p>
            Last 10 minutes · {plural(plugin.strikes, 'strike')} ·{' '}
            {plural(plugin.late, 'late reply', 'late replies')}
          </p>
          <p>
            {plural(plugin.rebuilds, 'automatic restart')} · {plural(plugin.leaked, 'stuck thread')}{' '}
            · {plural(plugin.dropped_events, 'dropped event')}
          </p>
          {plugin.hash && <code className="break-all text-xs">{plugin.hash}</code>}
        </Stack>
      </details>
      {plugin.pinned && <p>The switch is managed by server configuration.</p>}
      {confirm && plugin.on && !plugin.pinned ? (
        <Stack gap="sm">
          <p>Disable {plugin.name}? Its rules will stop applying everywhere. Its data is kept.</p>
          <Row gap="sm" wrap>
            <Button size="md" disabled={busy} onClick={() => setConfirm(false)}>
              Cancel
            </Button>
            <Button size="md" variant="filled-danger" disabled={busy} onClick={() => change(false)}>
              Confirm disable
            </Button>
          </Row>
        </Stack>
      ) : (
        <Row gap="sm" wrap>
          {recover && !plugin.restart_needed && (
            <Button size="md" variant="tonal" disabled={busy} onClick={() => change(true)}>
              {suspended ? 'Enable again' : 'Restart'} {plugin.name}
            </Button>
          )}
          {!plugin.pinned && (
            <Button
              size="md"
              variant={plugin.on ? 'danger' : 'tonal'}
              disabled={busy}
              onClick={() => (plugin.on ? setConfirm(true) : change(true))}
            >
              {plugin.on ? 'Disable' : 'Enable'} {plugin.name}
            </Button>
          )}
        </Row>
      )}
    </Surface>
  )
}

export function ServerPlugins() {
  const { busy, submit, error } = useOperatorAction()
  return (
    <OperatorPanel
      id="site_plugins"
      title="Server plugins"
      read={signal => ask.call(ops.admin_plugins, { signal })}
    >
      {(plugins, _refresh, saved) => (
        <Stack gap="sm">
          {error && (
            <p role="alert" className="text-sm text-error">
              {error}
            </p>
          )}
          {!plugins.length && <p>No plugins are installed on this server.</p>}
          {plugins.some(plugin => plugin.restart_needed) && (
            <p role="alert">
              Restart this server copy. Too many plugin threads are stuck for it to restart
              handlers.
            </p>
          )}
          {plugins.map(plugin => (
            <ServerPluginRow
              key={JSON.stringify([plugin.id, plugin.hash, plugin.on, plugin.pinned])}
              plugin={plugin}
              busy={busy}
              change={on =>
                submit(
                  ask.call(ops.admin_plugins_switch, { path: { id: plugin.id }, body: { on } }),
                  result => saved(plugins.map(item => (item.id === plugin.id ? result : item)))
                )
              }
            />
          ))}
        </Stack>
      )}
    </OperatorPanel>
  )
}
