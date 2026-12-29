'use client'

import { handleName, personCalled, serverCalled, serverName } from '../../lib/names'
import type { ServerSummaryLite, UserRef } from '../../lib/types'
import { Name } from '../name'

// Keep the exact identifier visible beside a different display name, even when
// two results have the same display name. Both parts follow the viewer's filter.
export function AdminAccountName({
  account,
}: {
  account: Pick<UserRef, 'display_name' | 'username'>
}) {
  const display = account.display_name || account.username
  return (
    <>
      <Name of={personCalled(display, account.username)} />
      {display !== account.username && (
        <Name
          of={handleName(account.username)}
          before=" ("
          after=")"
          look="text-on-surface-variant"
        />
      )}
    </>
  )
}

export function AdminServerName({ server }: { server: ServerSummaryLite }) {
  const display = serverName(server)
  return (
    <>
      <Name of={display} />
      {display.text !== server.name && (
        <Name of={serverCalled(server.name)} before=" (" after=")" look="text-on-surface-variant" />
      )}
    </>
  )
}
