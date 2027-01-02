'use client'

import { useStore } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import type { PlainAsk } from '../../lib/e2ee/dm_call'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { Dialog } from '../ui'

const askText = (ask: PlainAsk) =>
  ask.repeat
    ? ' keeps switching this call to plain'
    : ask.reason === 'unsupported'
      ? "'s browser can't encrypt calls."
      : ' switched this call to plain.'

// Someone in the call went plain: continue without end-to-end encryption, or leave (the default).
export function CallConsent() {
  const ask = useStore(s => s.e2ee.call?.ask ?? null)
  const consent = useStore(s => s.e2eeCallConsent)
  const hangup = useStore(s => s.hangupCall)
  if (!ask) return null
  const leave = () => hangup()
  const stay = () => void consent()
  return (
    <Dialog
      title={ask.repeat || ask.refused ? 'Call switched to plain' : 'Continue without encryption?'}
      onClose={ask.repeat ? stay : leave}
      layer="confirm"
    >
      <Stack gap="lg" data-call-consent={ask.repeat ? 'repeat' : ask.refused ? 'refused' : 'ask'}>
        <p className="text-sm text-on-surface">
          <Name of={handleName(ask.user)} />
          {askText(ask)}
          {ask.refused
            ? ' You require encrypted calls.'
            : ask.repeat
              ? ''
              : ' Continue without end-to-end encryption?'}
        </p>
        <Row gap="sm" justify="end" wrap>
          {!ask.refused && (
            <Button size="md" onClick={stay}>
              {ask.repeat ? 'Stay' : 'Continue'}
            </Button>
          )}
          <Button variant="filled" size="md" onClick={leave} autoFocus>
            Leave
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
