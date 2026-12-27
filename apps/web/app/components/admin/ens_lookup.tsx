'use client'

import { useState } from 'react'
import { useClock, useConn } from '../../lib/client/react'
import {
  ENS_CARD,
  ensCardCid,
  ensName,
  operatorLookup,
  type operatorRecord,
} from '../../lib/ens_contact'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { NameInput } from '../name'
import { CopyButton } from '../share_code'
import { FieldError } from '../ui'
import { useOperatorAction } from './infrastructure'

// Publishing is always separate, in the operator's own ENS manager.
export function EnsAnchorRecord({ cid }: { cid: string }) {
  const value = 'ipfs://' + cid
  if (!ensCardCid(value)) return null
  return (
    <Stack gap="xs" text="sm">
      <p>
        ENS text key · <code className="wrap-anywhere">{ENS_CARD}</code>
      </p>
      <p>
        Value ·{' '}
        <Covered what="address" as="code" look="break-all">
          {value}
        </Covered>
      </p>
      <Row wrap gap="sm">
        <CopyButton text={ENS_CARD} label="Copy ENS text key" />
        <CopyButton text={value} label="Copy ENS card record" />
      </Row>
    </Stack>
  )
}

type Props = {
  anchor?: { cid: string; expires: number } | null
  address?: string
  disabled?: boolean
  onUse?: (record: string) => void
}

export function EnsLookup({ anchor, address, disabled, onUse }: Props) {
  const [input, setInput] = useState('')
  const [result, setResult] = useState<ReturnType<typeof operatorRecord>>()
  const { busy, error, submit, clear } = useOperatorAction()
  const host = useConn().host
  const clock = useClock()
  const name = ensName(address ?? input)
  return (
    <Surface pad="md" radius="lg" gap="sm">
      {address === undefined && (
        <Stack as="label" text="sm" gap="xs">
          ENS name
          <NameInput
            value={input}
            autoCapitalize="none"
            autoComplete="off"
            autoCorrect="off"
            spellCheck={false}
            placeholder="chat.eth"
            disabled={busy}
            onChange={e => {
              clear()
              setResult(undefined)
              setInput(e.target.value)
            }}
          />
        </Stack>
      )}
      <p className="text-sm">
        Looking up this name sends it to <Covered what="address">{host}</Covered> for an on-chain
        card record. Use only a local Helios node with a checkpoint you trust. Its Ethereum
        providers may see the query. This device cannot verify the lookup.
      </p>
      <Button
        place="self-start"
        busy={busy}
        disabled={disabled || !name}
        onClick={() => {
          if (!name) return
          setResult(undefined)
          submit(operatorLookup(name), setResult)
        }}
      >
        Look up ENS card
      </Button>
      <FieldError
        message={
          input && !name
            ? 'Enter an ASCII name such as chat.eth.'
            : result === null
              ? 'The lookup returned an invalid or unrelated record.'
              : error
        }
      />
      {result && result.name === name && (
        <Stack gap="xs" text="sm">
          <div role="status" className="wrap-anywhere">
            <p>
              Found through <Covered what="address">{host}</Covered>'s lookup. Not checked on this
              device.
            </p>
            <p>
              <Covered what="address">{result.name}</Covered> · Mainnet block {result.block}
            </p>
            <Covered what="address" as="code">
              {result.card}
            </Covered>
            {anchor && anchor.expires * 1000 > clock.now() && (
              <p>
                {result.card === 'ipfs://' + anchor.cid
                  ? 'The record matches the anchor shown above.'
                  : 'The record differs from the anchor shown above.'}
              </p>
            )}
          </div>
          {onUse ? (
            <Button disabled={disabled} place="self-start" onClick={() => onUse(result.card)}>
              Use record for HTTPS check
            </Button>
          ) : (
            <CopyButton text={result.card} label="Copy reported card record" />
          )}
        </Stack>
      )}
    </Surface>
  )
}
