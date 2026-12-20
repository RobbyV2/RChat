'use client'

import { useState } from 'react'
import { useAccount } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import { heldLinkSession } from '../../lib/client/instance_links'
import { handleName } from '../../lib/names'
import { AddInstanceFlow } from '../add_instance'
import { Button, CheckRow, RadioRow } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { Dialog } from '../ui'

export function AccountPicker({
  users,
  username,
  select,
  remember,
  rememberAccount,
  back,
}: {
  users: readonly string[]
  username?: string
  select(session: AccountSession | null, username?: string): void
  remember: boolean
  rememberAccount(on: boolean): void
  back: string
}) {
  const [adding, add] = useState(false)
  const { origin } = useAccount().conn
  return (
    <Stack as="fieldset" gap="sm">
      <legend className="text-sm font-medium">Continue as</legend>
      <Row gap="md" wrap>
        {users.map(user => (
          <RadioRow
            key={user}
            name="authorization-account"
            checked={username === user}
            label={<Name of={handleName(user, true)} />}
            onChange={() => select(heldLinkSession(origin, user), user)}
          />
        ))}
        <Button onClick={() => add(true)}>
          {users.length ? 'Use another account' : 'Sign in'}
        </Button>
      </Row>
      {username && (
        <CheckRow
          label="Remember this account for this application"
          checked={remember}
          onChange={rememberAccount}
        />
      )}
      {adding && (
        <Dialog full title="Sign in to RChat" onClose={() => add(false)}>
          <AddInstanceFlow
            linkTarget
            initialOrigin={origin}
            providerBack={back}
            onDone={session => {
              add(false)
              select(session)
            }}
            onCancel={() => add(false)}
          />
        </Dialog>
      )}
    </Stack>
  )
}
