'use client'

import type { ReactNode } from 'react'
import { RefreshCw } from 'lucide-react'
import { sendTo, type Ask } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useAccountSource, useAction } from '../loaded'
import { PageRow } from '../settings_page'
import { useConfirmation } from '../sso/use_confirmation'
import { loadConfig } from './config_state'

// Only read the site's saved state on entry. Checks, publication and policy
// changes require an operator action, and must never be replayed on refresh.
export function OperatorPanel<T>({
  id,
  title,
  read,
  children,
}: {
  id: string
  title: string
  read: (signal: AbortSignal) => Ask<T>
  children: (value: T, refresh: () => void, saved: (value: T) => void) => ReactNode
}) {
  const account = useAccount()
  const [load, source] = useAccountSource(read, [])
  function saved(value: T) {
    source.change(() => value)
    loadConfig(account)
  }
  return (
    <PageRow id={id}>
      <Stack gap="md">
        <Row wrap gap="sm" justify="between">
          <h2 className="font-medium">{title}</h2>
          <Button icon={RefreshCw} onClick={source.refresh}>
            Refresh
          </Button>
        </Row>
        <Loaded load={load} what={title.toLowerCase()}>
          {value => children(value, source.refresh, saved)}
        </Loaded>
      </Stack>
    </PageRow>
  )
}

export function useOperatorAction() {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run, fail } = useAction()
  const active = () => current() && !!account.store.getState().me?.is_site_admin
  function submit<T>(request: Ask<T>, done: (result: T) => void, check?: Ask<void>) {
    void run(async () => {
      if (!active()) return
      if (check) {
        await sendTo(account, check)
        if (!active()) return
      }
      const result = await sendTo(account, request)
      if (active()) done(result)
    })
  }
  return { busy, error, submit, clear: () => fail(null) }
}
