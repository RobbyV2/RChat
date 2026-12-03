'use client'

import { useState } from 'react'
import type { NameValue } from '../lib/names'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { Name } from './name'
import { PermChecks, type PermItem } from './settings_fields'
import { Dialog, FieldError } from './ui'

// Making someone an admin, or changing what an admin may do: the permissions to give, each
// offered only where `allowed` says the giver may. `save` answers why it failed, or null.
export interface AdminSource {
  name: NameValue
  appointing: boolean
  items: PermItem[]
  value: bigint
  allowed: (mask: bigint) => boolean
  save: (mask: bigint) => Promise<string | null>
}

export function AdminDialog({ source, onClose }: { source: AdminSource; onClose: () => void }) {
  const [mask, setMask] = useState(source.value)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const ok = mask !== 0n && mask !== source.value && source.allowed(mask)
  const save = async () => {
    if (!ok || busy) return
    setBusy(true)
    const why = await source.save(mask)
    setBusy(false)
    if (why) setError(why)
    else onClose()
  }
  return (
    <Dialog title={source.appointing ? 'Make Admin' : 'Admin Permissions'} onClose={onClose}>
      <Stack gap="lg">
        <Stack gap="md">
          <p className="text-sm text-on-surface-variant">
            What <Name of={source.name} /> may do as an admin:
          </p>
          <PermChecks
            items={source.items}
            value={mask}
            onChange={setMask}
            allowed={v => v === 0n || source.allowed(v)}
          />
          {mask === 0n && (
            <p className="text-xs text-on-surface-variant">
              An admin keeps at least one permission.
            </p>
          )}
          <FieldError message={error} />
        </Stack>
        <Row gap="sm" justify="end">
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="filled" size="md" onClick={() => void save()} disabled={!ok || busy}>
            {source.appointing ? 'Make admin' : 'Save'}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
