'use client'

import { useEffect, useRef, useState } from 'react'
import { ask, ops, sendTo } from '../lib/asks'
import { useAccount } from '../lib/client/react'
import { errorText } from '../lib/store'
import { refusalOf } from '../lib/api_errors'
import { tooManyText } from '../lib/rate_limit'
import { invalidCode, registrationCode } from '../lib/registration_code'
import { instanceAddress, serverCalled } from '../lib/names'
import { Button, TextField } from './controls'
import { Covered } from './covered'
import { Row, Stack } from './layout'
import { useAction } from './loaded'
import { Name } from './name'
import { FieldError } from './ui'
import { SignInCheck } from './trust/solve_progress'

export type CheckedCode = { code: string; label: string | null; servers: string[] }

export function RegistrationCodeStep({
  initial,
  required,
  onChecked,
  onSkip,
}: {
  initial: string
  required: boolean
  onChecked: (code: CheckedCode) => void
  onSkip: () => void
}) {
  const account = useAccount()
  const [input, setInput] = useState(initial)
  const { busy, error, run, fail } = useAction()
  const linked = useRef(false)
  const active = useRef(false)
  useEffect(() => {
    active.current = true
    return () => {
      active.current = false
    }
  }, [])
  const submit = () => {
    const code = registrationCode(input)
    if (!code) return fail(invalidCode)
    const mark = account.lifetime.sessionMark()
    void run(
      async () => {
        const result = await sendTo(
          account,
          ask.call(ops.check_registration_code, { body: { code }, signal: mark })
        )
        if (mark.aborted || !active.current) return
        if (!result.ok) return fail(invalidCode)
        onChecked({ code, label: result.label, servers: result.servers })
      },
      {
        text: e => {
          const refusal = refusalOf(e)
          if (refusal.status === 429) return tooManyText(refusal.retryAfter)
          return refusal.status === 404 ? 'Registration codes are unavailable.' : errorText(e)
        },
      }
    )
  }
  useEffect(() => {
    if (!initial || linked.current) return
    linked.current = true
    submit()
  }, [])
  return (
    <Stack
      as="form"
      gap="md"
      onSubmit={event => {
        event.preventDefault()
        submit()
      }}
    >
      {required && (
        <p className="text-sm text-on-surface-variant">
          Sign-up needs a registration code. Ask the people who run{' '}
          <Name of={instanceAddress(account.conn.host)} look="wrap-anywhere" /> for one.
        </p>
      )}
      <Stack gap="none">
        <TextField
          label="Registration code"
          type="password"
          autoCapitalize="none"
          autoComplete="off"
          spellCheck={false}
          autoFocus
          required
          value={input}
          disabled={busy}
          onChange={e => {
            setInput(e.target.value)
            fail(null)
          }}
        />
        <FieldError message={error} />
      </Stack>
      <Button type="submit" variant="filled" size="md" busy={busy}>
        Continue
      </Button>
      <SignInCheck origin={account.conn.origin} />
      {!required && (
        <Button disabled={busy} onClick={onSkip}>
          Sign up without a code
        </Button>
      )}
    </Stack>
  )
}

export function RegistrationNotice({
  checked,
  disabled,
  change,
}: {
  checked: CheckedCode
  disabled: boolean
  change: () => void
}) {
  return (
    <Row gap="sm" wrap>
      <Stack gap="xs" place="grow basis-40" look="wrap-anywhere" role="status">
        <span className="text-sm font-medium">
          Code accepted
          {checked.label && (
            <>
              {' '}
              · <Covered what="value">{checked.label}</Covered>
            </>
          )}
        </span>
        {checked.servers.length > 0 && (
          <p className="text-sm text-on-surface-variant">
            You’ll join{' '}
            {checked.servers.map((server, i) => (
              <Name key={i} of={serverCalled(server)} before={i ? ', ' : ''} />
            ))}
            .
          </p>
        )}
      </Stack>
      <Button disabled={disabled} onClick={change}>
        Change code
      </Button>
    </Row>
  )
}
