'use client'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { phraseProof } from './proof'
import { useAccount } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import { signInFailure } from '../../lib/identity/sign_in'
import { START } from '../../lib/identity/second_factor'
import { Button, TextField } from '../controls'
import { Stack } from '../layout'
import type { PendingSignIn } from '../second_factor_step'
import { SignInCheck } from '../trust/solve_progress'
import { FieldError } from '../ui'
import { PhraseInput } from './phrase_input'

export function RecoverAccount({
  initial,
  locked,
  select,
  back,
  challenge,
  success,
}: {
  initial: string
  locked: boolean
  select: (username: string) => AccountSession | null
  back: () => void
  challenge: (pending: PendingSignIn) => void
  success: (account: AccountSession) => void
}) {
  const account = useAccount()
  const [username, setUsername] = useState(initial)
  const [words, setWords] = useState<string[] | null>(null)
  const [password, setPassword] = useState('')
  const [again, setAgain] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const name = username.trim().toLowerCase()
  const submit = async (e: FormEvent) => {
    e.preventDefault()
    if (!words || !password || !name || busy) return
    if (password !== again) {
      setError('The new passwords don’t match.')
      return
    }
    const target = select(name)
    if (!target) return
    const origin = target.conn.origin
    const mark = target.lifetime.sessionMark()
    const current = () =>
      mounted.current && target.conn.origin === origin && target.lifetime.sessionMark() === mark
    setError(null)
    setBusy(true)
    try {
      const { nonce, sig } = await phraseProof(target, name, words, 'recover', '', current)
      await target.store
        .getState()
        .recoverAccount({ username: name, nonce, sig, new: { password } }, current)
      if (current() && target.store.getState().me) success(target)
    } catch (e) {
      if (!current()) return
      const step = signInFailure(START, e)
      if (step.step === 'code')
        challenge({
          target,
          origin,
          username: step.username ?? name,
          step,
          shared: true,
          mark,
          recovery: true,
        })
      else setError(step.step === 'password' ? step.error : 'Could not recover this account.')
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Stack as="form" gap="md" onSubmit={submit}>
      <h2 className="font-medium">Recover your account</h2>
      <p className="text-sm text-on-surface-variant">
        Choose a new password. Your other sessions will sign out. If two-factor is on, you’ll need
        your authenticator app.
      </p>
      <TextField
        label="Username"
        value={username}
        autoComplete="username"
        readOnly={locked || busy}
        onChange={e => setUsername(e.target.value)}
      />
      <PhraseInput label="Your backup phrase" onWords={setWords} />
      <TextField
        label="New password"
        type="password"
        autoComplete="new-password"
        disabled={busy}
        value={password}
        onChange={e => setPassword(e.target.value)}
      />
      <TextField
        label="Confirm new password"
        type="password"
        autoComplete="new-password"
        disabled={busy}
        value={again}
        onChange={e => setAgain(e.target.value)}
      />
      <FieldError message={error} />
      <Button
        type="submit"
        variant="filled"
        disabled={!name || !words || !password || !again}
        busy={busy}
      >
        Reset password
      </Button>
      <Button onClick={back} disabled={busy}>
        Back to sign-in
      </Button>
      <SignInCheck origin={account.conn.origin} />
    </Stack>
  )
}
