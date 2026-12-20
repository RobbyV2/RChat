'use client'

import { useState } from 'react'
import type { ReAuthBody } from '../../../lib/api/gen'
import { cleanCode, cleanRecovery, groupCode } from '../../../lib/identity/totp_display'
import { Button, TextField } from '../../controls'
import { Stack } from '../../layout'

export function AuthenticatorField({
  input,
  change,
  autoFocus = false,
}: {
  input: string
  change: (code: string) => void
  autoFocus?: boolean
}) {
  return (
    <TextField
      label="Authenticator code"
      inputMode="numeric"
      autoComplete="one-time-code"
      autoFocus={autoFocus}
      placeholder="000 000"
      value={input}
      onChange={e => change(groupCode(e.target.value))}
    />
  )
}

export function SecondProof({ onChange }: { onChange: (body: ReAuthBody | null) => void }) {
  const [recovery, setRecovery] = useState(false)
  const [input, setInput] = useState('')
  const change = (value: string) => {
    setInput(value)
    const code = recovery ? cleanRecovery(value) : cleanCode(value)
    onChange(!code ? null : recovery ? { recovery_code: code } : { code })
  }
  return (
    <Stack gap="xs">
      {recovery ? (
        <TextField
          label="Recovery code"
          autoCapitalize="none"
          spellCheck={false}
          autoComplete="one-time-code"
          value={input}
          onChange={e => change(e.target.value)}
        />
      ) : (
        <AuthenticatorField input={input} change={change} />
      )}
      <Button
        type="button"
        place="self-start"
        onClick={() => {
          change('')
          setRecovery(!recovery)
        }}
      >
        {recovery ? 'Use your authenticator app' : 'Use a recovery code'}
      </Button>
    </Stack>
  )
}
