'use client'

import { RefreshCw } from 'lucide-react'
import type { NetworkCheck as Check } from '../../lib/api/gen'
import { ask, ops } from '../../lib/asks'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource } from '../loaded'
import { SettingNotes } from '../settings_fields'
import { CopyButton } from '../share_code'

export function NetworkDetails({ check }: { check: Check }) {
  const trust = check.trust
  const rows = [
    ['Your address', check.client_address],
    ['Address group', check.address_group],
    ['Address source', check.source === 'peer' ? 'Connection' : check.source],
    ['Connection peer', check.peer_address + (check.peer_trusted ? ' (trusted)' : '')],
    ['PROXY protocol', check.proxy_protocol],
    [
      'Public address',
      check.scheme + '://' + check.host + (check.public_url_pinned ? ' (fixed)' : ''),
    ],
    ['Proxy sign-in', check.forward_auth.enabled ? (check.forward_auth.preset ?? 'On') : 'Off'],
    ['Page pass', check.page_pass ? 'Valid' : 'None'],
    [
      'Proof of work',
      !trust.enabled ? 'Off' : trust.needs_token ? 'Valid token' : 'No token needed',
    ],
  ]
  return (
    <Stack gap="md">
      <Surface tone="base" radius="lg" pad="md" gap="sm">
        {rows.map(([title, value]) => (
          <Row gap="xs" justify="between" align="baseline" wrap key={title}>
            <span className="text-sm text-on-surface-variant">{title}</span>
            <span className="text-sm font-medium wrap-anywhere">{value}</span>
          </Row>
        ))}
      </Surface>
      {check.hints.map(hint => (
        <p key={hint} className="text-sm text-on-surface-variant">
          {hint}
        </p>
      ))}
      <Row gap="sm" wrap>
        <CopyButton label="Copy network check" text={JSON.stringify(check, null, 2)} />
      </Row>
    </Stack>
  )
}

export function NetworkCheck() {
  const [load, source] = useAccountSource(() => ask.call(ops.admin_network, {}), [])
  return (
    <SettingNotes>
      <Row justify="between" align="center" gap="sm" wrap>
        <p className="text-sm">How the server sees this connection</p>
        <Button icon={RefreshCw} onClick={() => source.refresh()}>
          Check again
        </Button>
      </Row>
      <Loaded load={load} what="the network check">
        {check => <NetworkDetails check={check} />}
      </Loaded>
    </SettingNotes>
  )
}
