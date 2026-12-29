'use client'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import type { SecondFactorReq } from '../lib/api/gen'
import type { AccountSession } from '../lib/client/session'
import { phraseProof } from './backup_phrase/proof'
import { digestHex } from '../lib/sha256'
import { utf8 } from '../lib/p2p/canonical'
import {
  START,
  heading,
  links,
  rememberLine,
  requestBody,
  switchMode,
} from '../lib/identity/second_factor'
import {
  rememberedDevice,
  signInFailure,
  type CodeStep,
  type FinishSignIn,
} from '../lib/identity/sign_in'
import { secondFactorOf } from '../lib/api_errors'
import { groupCode } from '../lib/identity/totp_display'
import { fieldLabelLook, signInFieldLook } from '../lib/controls'
import { Button, CheckRow } from './controls'
import { FieldError } from './ui'
import { Stack } from './layout'
import { PhraseInput } from './backup_phrase/phrase_input'
import { Name } from './name'
import { handleName } from '../lib/names'
import { SignInCheck } from './trust/solve_progress'

export interface PendingSignIn {
  target: AccountSession
  mark: ReturnType<AccountSession['lifetime']['sessionMark']>
  username: string
  origin: string
  step: CodeStep
  shared: boolean
  recovery?: boolean
}

export function providerChallenge(
  target: AccountSession,
  error: unknown,
  expected?: string | null
): PendingSignIn | null {
  const username = secondFactorOf(error)?.username
  const pin = expected ?? target.credentialTarget ?? target.store.getState().me?.username
  if (!username || (pin && pin !== username)) return null
  const step = signInFailure(START, error)
  if (step.step !== 'code' || (!step.mode && !step.locked)) return null
  return {
    target,
    mark: target.lifetime.sessionMark(),
    username,
    origin: target.conn.origin,
    step,
    shared: true,
  }
}

type Completion =
  | { onSuccess: (account: AccountSession) => void; finish?: never }
  | { finish: FinishSignIn; onSuccess?: never }

export function SecondFactorStep({
  pending,
  back,
  onSuccess,
  finish,
}: {
  pending: PendingSignIn
  back: (error?: string | null) => void
} & Completion) {
  const { target, username, origin, shared } = pending
  const [step, setStep] = useState(pending.step)
  const [input, setInput] = useState('')
  const [words, setWords] = useState<string[] | null>(null)
  const [attempt, setAttempt] = useState(0)
  const [remember, setRemember] = useState(false)
  const [busy, setBusy] = useState(false)
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const current = () =>
    mounted.current &&
    target.conn.origin === origin &&
    target.lifetime.sessionMark() === pending.mark
  const { mode } = step
  const label =
    !shared && mode === 'totp'
      ? rememberLine(target.store.getState().settings.two_factor_remember_days ?? 0)
      : null
  const code = requestBody(step, username, input, label && remember ? { remember: true } : {})
  const send = async (e: FormEvent) => {
    e.preventDefault()
    if (!current() || busy || !mode) return
    setBusy(true)
    try {
      let body: SecondFactorReq | null = code
      if (mode === 'phrase' && words) {
        const context = digestHex(utf8(step.pending))
        const phrase = await phraseProof(target, username, words, 'second_factor', context, current)
        body = { username, pending: step.pending, phrase }
      }
      if (!body || !current()) return
      if (finish) {
        await finish(body, current)
        return
      }
      const prior = pending.recovery ? rememberedDevice(target.conn, username) : null
      await target.store.getState().finishSignIn(body, current)
      prior?.forget()
      if (current() && target.store.getState().me?.username === username) onSuccess(target)
    } catch (error) {
      if (!current()) return
      const next = signInFailure(step, error)
      if (next.step === 'password') back(next.error)
      if (next.step === 'code') {
        setStep(next)
        setAttempt(a => a + 1)
        setInput('')
        setWords(null)
      }
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Stack as="form" gap="md" look="wrap-anywhere" onSubmit={send}>
      <p className="text-sm wrap-anywhere text-on-surface-variant">
        Signing in as <Name of={handleName(username, true)} />
      </p>
      {step.locked && <p role="alert">{step.locked}</p>}
      {mode === 'phrase' ? (
        <PhraseInput key={attempt} label={heading(mode)} onWords={setWords} />
      ) : mode ? (
        <Stack as="label" gap="2xs">
          <span className={fieldLabelLook}>{heading(mode)}</span>
          <input
            key={mode}
            className={`${signInFieldLook} edge-outline focus-visible:edge-primary`}
            inputMode={mode === 'totp' ? 'numeric' : 'text'}
            autoComplete="one-time-code"
            autoFocus
            autoCapitalize="none"
            spellCheck={false}
            disabled={busy}
            value={input}
            onChange={e => setInput(mode === 'totp' ? groupCode(e.target.value) : e.target.value)}
          />
        </Stack>
      ) : null}
      <FieldError message={step.error} />
      {label && <CheckRow label={label} checked={remember} onChange={setRemember} />}
      {mode && (
        <Button
          type="submit"
          size="md"
          variant="filled"
          disabled={busy || !(mode === 'phrase' ? words : code)}
        >
          Log in
        </Button>
      )}
      <SignInCheck origin={origin} />
      {links(step).map(link => (
        <Button
          type="button"
          key={link.mode}
          disabled={busy}
          onClick={() => {
            const next = switchMode(step, link.mode)
            if (next.step === 'code') setStep(next)
            setWords(null)
            setInput('')
            setRemember(false)
          }}
        >
          {link.label}
        </Button>
      ))}
      <Button type="button" disabled={busy} onClick={() => back()}>
        Back to sign-in
      </Button>
    </Stack>
  )
}
