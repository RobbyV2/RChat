import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ServerPluginRow } from '../../components/admin/server_plugins'
import type { ServerPluginStatus } from '../api/gen'

const plugin: ServerPluginStatus = {
  id: 'quiet_channels',
  name: 'Quiet channels',
  version: '1.0.0',
  tier: 'stable',
  kind: 'feature',
  hash: 'a'.repeat(64),
  source: 'path:plugins/local/quiet_channels',
  description: 'Quiet hours',
  state: 'on',
  on: true,
  pinned: false,
  fails_closed: true,
  strikes: 0,
  late: 0,
  alerting: false,
  rebuilds: 0,
  leaked: 0,
  dropped_events: 0,
  restart_needed: false,
}
const row = (status: Partial<ServerPluginStatus>) =>
  renderToStaticMarkup(
    <ServerPluginRow
      plugin={{ ...plugin, ...status }}
      busy={false}
      change={() => {
        throw new Error('Rendering must never change the plugin switch.')
      }}
    />
  )

test('a suspension can be cleared independently of the pinned switch', () => {
  const suspended = row({ pinned: true, state: 'off_failures', fails_closed: false, strikes: 3 })
  expect(suspended).toContain('Suspended')
  expect(suspended).toContain('Enable again Quiet channels')
  expect(suspended).not.toContain('Disable Quiet channels')
  expect(row({ pinned: true, on: false, state: 'off' })).not.toContain('<button')
})

test('recovery and operator disablement are separate actions for a failing check', () => {
  const failing = row({ alerting: true, late: 3 })
  expect(failing).toContain('Restart Quiet channels')
  expect(failing).toContain('Disable Quiet channels')
  expect(failing).toContain('Affected actions are blocked')
  expect(failing).not.toContain('Confirm disable')
  expect(row({ rebuilds: 1, pinned: true })).toContain('Restart Quiet channels')
  expect(row({ rebuilds: 1, restart_needed: true })).not.toContain('Restart Quiet channels')
  expect(row({ on: false, state: 'off', alerting: true })).toContain('Enable Quiet channels')
})

test('health distinguishes recent failures, stuck threads and dropped events', () => {
  const markup = row({ strikes: 2, late: 1, leaked: 3, dropped_events: 4 })
  for (const line of [
    plugin.source,
    '2 strikes',
    '1 late reply',
    '3 stuck threads',
    '4 dropped events',
  ])
    expect(markup).toContain(line)
})
