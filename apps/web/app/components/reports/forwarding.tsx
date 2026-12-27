'use client'

import { useId, useState } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import {
  canForward,
  LOCAL_ONLY,
  onlyLocalRecipient,
  type ForwardChoice,
} from '../../lib/fed/reports'
import type { HostStatus } from '../../lib/fed/status'
import type { LetterNode } from '../../lib/letters/types'
import { instanceAddress } from '../../lib/names'
import { isHomeHost } from '../../lib/qualified'
import { CheckRow, RadioRow } from '../controls'
import { useHostStatus } from '../host_chip'
import { Surface } from '../layout'
import { Name } from '../name'

export function ForwardOptions({
  host,
  status,
  letter,
  badge = false,
  onlyYou,
  sealed,
  choice,
  setChoice,
}: {
  host: string
  status: HostStatus | null
  letter: boolean
  badge?: boolean
  onlyYou: boolean
  sealed: boolean
  choice: ForwardChoice
  setChoice: (choice: ForwardChoice) => void
}) {
  const group = useId()
  if (!canForward(host, status)) return null
  const site = <Name of={instanceAddress(host)} />
  return (
    <Surface tone="low" pad="sm" gap="xs" data-forward-options="">
      <CheckRow
        label={<>Also tell {site}</>}
        checked={choice.forward}
        onChange={on => setChoice({ ...LOCAL_ONLY, forward: on })}
      />
      {choice.forward && (
        <>
          {letter && (
            <>
              <RadioRow
                name={group}
                checked={choice.scope === 'message'}
                label="Only the reported message"
                onChange={() => setChoice({ ...choice, scope: 'message' })}
              />
              <RadioRow
                name={group}
                checked={choice.scope === 'earlier'}
                label="With their earlier messages in this letter"
                onChange={() => setChoice({ ...choice, scope: 'earlier' })}
              />
            </>
          )}
          <CheckRow
            label="Include my note"
            checked={choice.include_note}
            onChange={include_note => setChoice({ ...choice, include_note })}
          />
          <p className="text-sm text-on-surface-variant">
            {letter ? (
              <>
                {site} gets references to the reported messages, never your name. It can see who it
                delivered them to.
              </>
            ) : badge ? (
              <>
                Your instance will check the account badge and send it with the reported server
                evidence to {site}. P2P direct messages can’t be sent to {site}. Only messages in
                P2P servers can.
              </>
            ) : (
              <>{site} gets the reported account and reason, never your name.</>
            )}
          </p>
          {onlyYou && (
            <p className="text-sm font-medium">
              This message went only to you, so {site} can tell it was you.
            </p>
          )}
          {sealed && (
            <p className="text-sm">
              You also share the keys for the selected messages with {site}. Its moderators can read
              the messages and anything shared inside them.
            </p>
          )}
          {choice.include_note && (
            <p className="text-sm">
              Your note will be sent as written. Leave out anything that could identify you.
            </p>
          )}
        </>
      )}
    </Surface>
  )
}

export function useForwardOptions(host: string | null, node?: LetterNode, badge = false) {
  const status = useHostStatus(host)
  const account = useAccount()
  const home = useStore(s => s.instance?.host || s.instanceHost || account.conn.host)
  const me = useStore(s => s.me?.username)
  const [choice, setChoice] = useState(LOCAL_ONLY)
  const shown = host && !isHomeHost(host, home) && canForward(host, status)
  return {
    fields: shown ? (
      <ForwardOptions
        host={host}
        status={status}
        letter={!!node}
        badge={badge}
        sealed={!!node?.opened}
        onlyYou={!!node && !!me && onlyLocalRecipient(node, home, me)}
        choice={choice}
        setChoice={setChoice}
      />
    ) : null,
    // Omit the new fields entirely for older servers and on a local report.
    selected: shown && choice.forward ? choice : undefined,
    reset: () => setChoice(LOCAL_ONLY),
  }
}
