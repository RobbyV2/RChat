'use client'

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { AccountSession } from '../lib/client/session'
import type { InstanceInfo } from '../lib/types'
import { askHandoff, finishHandoff, handoffOffer, startHandoff } from '../lib/domain_handoff'
import { Button, ButtonLink, RadioRow } from './controls'
import { Row, Stack, Surface } from './layout'
import { SlowCheckDialog } from './trust/slow_confirm'

type Offer = NonNullable<Awaited<ReturnType<typeof handoffOffer>>>
type Question = Awaited<ReturnType<typeof askHandoff>>

// Failure to verify discovery leaves the ordinary sign-in form alone.
export function DomainHandoffOffer({
  account,
  info,
}: {
  account: AccountSession
  info: InstanceInfo | null
}) {
  const [offer, setOffer] = useState<Offer | null>(null)
  const [more, setMore] = useState(false)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const active = useRef<AbortController | null>(null)
  useEffect(() => {
    const task = new AbortController()
    active.current = task
    setOffer(null)
    setFailed(false)
    setMore(false)
    setBusy(false)
    void handoffOffer(account, info, task.signal)
      .then(verified => {
        if (!task.signal.aborted) setOffer(verified)
      })
      .catch(() => {})
    return () => task.abort()
  }, [account, info])

  if (!offer?.sources.length || offer.loginInfo !== info) return null
  if (offer.browser === 'standalone')
    return (
      <p className="text-sm text-on-surface-variant">
        Open this site in your browser to continue with an account from another address.
      </p>
    )
  function start(source: string, verified: Offer) {
    const task = active.current
    if (busy || !task || task.signal.aborted) return
    setBusy(true)
    void startHandoff(account, verified, source, task.signal).catch(() => {
      if (!task.signal.aborted) {
        setBusy(false)
        setFailed(true)
      }
    })
  }

  return (
    <Stack gap="sm">
      {failed ? (
        <p role="alert">This sign-in option is no longer available. Sign in here instead.</p>
      ) : (
        <>
          <p className="text-sm font-medium">Continue with your account from</p>
          {(more ? offer.sources : offer.sources.slice(0, 3)).map(source => (
            <Button
              key={source}
              variant="tonal"
              size="md"
              disabled={busy}
              onClick={() => start(source, offer)}
            >
              <bdi dir="ltr" className="break-all">
                {new URL(source).host}
              </bdi>
            </Button>
          ))}
          {!more && offer.sources.length > 3 && (
            <Button disabled={busy} onClick={() => setMore(true)}>
              More
            </Button>
          )}
        </>
      )}
    </Stack>
  )
}

function Consent({ question, fail }: { question: Question; fail: () => void }) {
  const { host, name, choices } = question
  const [username, select] = useState(choices.length === 1 ? choices[0].username : '')
  const [busy, setBusy] = useState(false)
  const decide = (choice: string | null) => {
    if (busy) return
    setBusy(true)
    void question.decide(choice).catch(fail)
  }
  return (
    <>
      <Stack gap="xs">
        <h1 className="text-xl font-medium">
          Sign in to{' '}
          <bdi dir="ltr" className="break-all">
            {host}
          </bdi>
        </h1>
        {name !== host && (
          <p>
            <bdi className="break-words">{name}</bdi>
          </p>
        )}
        <p className="text-sm text-on-surface-variant">
          This address is part of the same site as{' '}
          <bdi dir="ltr" className="break-all">
            {location.host}
          </bdi>
          .
        </p>
      </Stack>
      {choices.length ? (
        <>
          <Stack as="fieldset" gap="xs">
            <legend className="text-sm font-medium">Use this account</legend>
            {choices.map(choice => (
              <RadioRow
                key={choice.username}
                name="account"
                disabled={busy}
                checked={choice.username === username}
                onChange={() => select(choice.username)}
                label={<bdi className="break-all">@{choice.username}</bdi>}
                line={
                  choice.display ? <bdi className="break-words">{choice.display}</bdi> : undefined
                }
              />
            ))}
          </Stack>
          <p className="text-sm">
            Continue only if you started this sign-in. The address above will have access to your
            account. Signing out on either address signs you out of both.
          </p>
          <Row gap="sm" justify="end" wrap>
            <Button disabled={busy} size="md" onClick={() => decide(null)}>
              Cancel
            </Button>
            <Button
              disabled={!username || busy}
              variant="filled"
              size="md"
              onClick={() => decide(username)}
            >
              Continue
            </Button>
          </Row>
        </>
      ) : (
        <>
          <p>
            Sign in here first, then restart from{' '}
            <bdi dir="ltr" className="break-all">
              {host}
            </bdi>
            .
          </p>
          <Row gap="sm" justify="end">
            <Button disabled={busy} onClick={() => decide(null)}>
              Cancel
            </Button>
            <ButtonLink href="/login/" variant="filled" size="md">
              Sign in here
            </ButtonLink>
          </Row>
        </>
      )}
    </>
  )
}

export function DomainHandoffPage({ returning = false }: { returning?: boolean }) {
  const fragment = useRef<string | null>(null)
  const [question, setQuestion] = useState<Question | null>(null)
  const [problem, setProblem] = useState('')
  const expired = 'This sign-in link expired or is unavailable. Sign in again.'

  useLayoutEffect(() => {
    const task = new AbortController()
    const { signal } = task
    const path = returning ? '/handoff/return' : '/handoff'
    // Clear credentials before starting any work, including discovery. Reuse
    // the captured input across React's development-only effect restart.
    if (fragment.current === null) {
      const { pathname, hash, search } = location
      const raw = !search && (pathname === path || pathname === path + '/') ? hash : ''
      try {
        window.history.replaceState(null, '', pathname)
        fragment.current = raw
      } catch {
        fragment.current = ''
      }
    }
    const leave = () => {
      task.abort()
      fragment.current = ''
      setQuestion(null)
      setProblem(expired)
    }
    window.addEventListener('pagehide', leave)
    void Promise.resolve()
      .then(async () => {
        if (signal.aborted) return
        const input = fragment.current
        fragment.current = ''
        if (!input) throw Error(expired)
        if (returning) {
          const result = await finishHandoff(input, signal)
          if (!signal.aborted && result === 'cancelled') setProblem('Sign-in cancelled.')
        } else {
          const ask = await askHandoff(input, signal)
          if (!signal.aborted) setQuestion(ask)
        }
      })
      .catch(() => {
        if (!signal.aborted) setProblem(expired)
      })
    return () => {
      window.removeEventListener('pagehide', leave)
      task.abort()
    }
  }, [returning])

  return (
    <Surface tone="plain" radius="none" pad="lg" place="min-h-app">
      <SlowCheckDialog />
      <Surface as="main" tone="low" pad="lg" gap="lg" place="m-auto w-full max-w-md">
        {problem ? (
          <>
            <p role="alert">{problem}</p>
            <ButtonLink href="/login/" variant="filled" size="md">
              Sign in
            </ButtonLink>
          </>
        ) : question ? (
          <Consent question={question} fail={() => setProblem(expired)} />
        ) : (
          <p role="status">{returning ? 'Signing you in…' : 'Checking this sign-in…'}</p>
        )}
      </Surface>
    </Surface>
  )
}
