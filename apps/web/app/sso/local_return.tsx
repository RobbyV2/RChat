'use client'
import { Button, TextField } from '../components/controls'
import { Stack, Surface } from '../components/layout'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { useRouter } from 'next/navigation'
import { acceptRecentConfirmation, confirmationLoginGuard } from '../lib/provider_confirmation'
import {
  SecondFactorStep,
  providerChallenge,
  type PendingSignIn,
} from '../components/second_factor_step'
import type { SecondFactorReq } from '../lib/api/gen'
import { authBrowser } from '../lib/platform'
import {
  beginLogin,
  INTENT_TTL_MS,
  challengeOf,
  readIntent,
  clearIntent,
  deliverReturn,
  parseReturn,
  canForward,
  errorText,
  type SsoIntent,
} from '../lib/sso'
import { allowsAccountOrigin, refreshHostedPolicy } from '../lib/client/hosted_policy'
import { createSavedSession } from '../lib/client/saved_session'
import { client } from '../lib/client/client'
import type { AccountSession } from '../lib/client/session'
import { accountPath } from '../lib/view'
import { routeOwnerFor } from '../lib/client/account_paths'
import { NAME_MAX } from '../lib/rules'
import type { ExchangeResponse } from '../lib/types'
import { sameSecret, Secret } from '../lib/secret'
import { time } from '../lib/platform/time'
import { refusalOf, statusOf, type RefusalKind } from '../lib/api_errors'

// Whether `e` is a refusal of `kind` about `control`.
const refused = (e: unknown, kind: RefusalKind, control: string): boolean => {
  const r = refusalOf(e)
  return r.kind === kind && r.control === control
}

export function LocalReturn({ forward }: { forward?: { code: string; verifier: string } }) {
  const router = useRouter(),
    [error, setError] = useState(''),
    [challenge, setChallenge] = useState<PendingSignIn | null>(null),
    [picker, setPicker] = useState<Extract<ExchangeResponse, { kind: 'pick_username' }> | null>(
      null
    ),
    [retry, setRetry] = useState<Pick<
      SsoIntent,
      'origin' | 'provider' | 'username' | 'back' | 'confirm' | 'forward' | 'at'
    > | null>(null),
    [name, setName] = useState(''),
    [busy, setBusy] = useState(false)
  const pending = useRef<{ intent: SsoIntent; account: AccountSession; code: string } | null>(null)
  const restarted = useRef<SsoIntent | null>(null)
  const temporary = useRef<AccountSession | null>(null)
  const releaseTemporary = () => {
    const account = temporary.current
    temporary.current = null
    if (account && !account.store.getState().token && client.live().includes(account))
      account.store.dispose()
  }
  const mounted = useRef(false)
  const challengeVersion = useRef<ReturnType<typeof client.shownVersion> | null>(null)
  async function exchange(username?: string, factor?: SecondFactorReq, active = () => true) {
    const p = pending.current
    if (!p) return
    const { intent: i, account, code } = p
    const { origin, provider, username: savedName, back, confirm, at } = i
    const retryTarget = {
      origin,
      provider,
      username: savedName,
      back,
      confirm,
      forward: i.forward,
      at,
    }
    const shownVersion = factor ? challengeVersion.current : client.shownVersion()
    const valid = () =>
      active() &&
      (!(i.confirm || i.forward) || client.shownVersion() === shownVersion) &&
      mounted.current &&
      readIntent()?.verifier === i.verifier &&
      allowsAccountOrigin(i.origin)
    setBusy(true)
    setError('')
    try {
      const result = await account.store.getState().ssoExchange(
        {
          ...(factor ? { factor } : { code, verifier: i.verifier, username }),
          ...(i.forward && !factor ? { forward: true as const } : {}),
          ...(i.confirm && i.username ? { confirm_as: i.username } : {}),
        },
        valid
      )
      if (!valid()) return
      if (result.kind === 'pick_username') {
        if (i.username) {
          setRetry(retryTarget)
          throw new Error(
            `This provider account is not linked to ${i.username} on ${account.conn.host}. Restart sign-in with the provider account linked to that username.`
          )
        }
        setPicker(result)
        setName(i.username ?? result.suggestion ?? '')
        return
      }
      if (result.kind !== 'session') throw new Error(errorText('failed'))
      clearIntent(i)
      pending.current = null
      releaseTemporary()
      const signedIn = client
        .live()
        .find(
          a =>
            a.conn.origin === i.origin &&
            sameSecret(a.store.getState().token, Secret.from(result.token))
        )
      if (signedIn && client.show(signedIn, 'none')) {
        if (i.confirm && i.username && i.username === signedIn.store.getState().me?.username) {
          acceptRecentConfirmation(
            signedIn,
            i.username,
            result.token,
            i.provider,
            result.confirmation ?? undefined
          )
          signedIn.store.getState().openDialog({ kind: 'settings', section: 'profile' })
        }
        router.replace(accountPath(i.back, routeOwnerFor(signedIn)))
      }
    } catch (e) {
      if (!mounted.current) return
      if (factor) throw e
      const step = valid() && providerChallenge(account, e, i.username)
      if (step) {
        challengeVersion.current = shownVersion
        setPicker(null)
        setChallenge(step)
        return
      }
      const message = e instanceof Error ? e.message : errorText('failed')
      const mismatch =
        i.confirm && statusOf(e) === 403 && message === 'Account does not match linked sign-in'
      if (valid() && i.username && (/saved username/.test(message) || mismatch))
        setRetry(retryTarget)
      if (username && statusOf(e) === 400 && !/expired/i.test(message)) {
        setError(message)
        return
      }
      clearIntent(i)
      pending.current = null
      releaseTemporary()
      setPicker(null)
      setError(
        mismatch
          ? `Sign in with the provider account linked to ${i.username} on ${account.conn.host}.`
          : statusOf(e) === 403
            ? errorText(
                refused(e, 'locked', 'suspension') || /suspend/i.test(message)
                  ? 'suspended'
                  : refused(e, 'off_site', 'registration') || /closed/i.test(message)
                    ? 'closed'
                    : 'not_allowed'
              )
            : message
      )
    } finally {
      if (mounted.current) setBusy(false)
    }
  }
  useEffect(() => {
    mounted.current = true
    let live = true
    void refreshHostedPolicy().then(async () => {
      if (!live) return
      const i = readIntent(),
        search = location.search,
        result = forward
          ? i?.forward && canForward(i.origin) && i.verifier === forward.verifier
            ? { code: forward.code }
            : null
          : i?.forward
            ? null
            : parseReturn(search)
      if (
        !i ||
        !result ||
        !allowsAccountOrigin(i.origin) ||
        (authBrowser().returnTo === 'web' && i.origin !== location.origin)
      ) {
        setError(errorText('expired'))
        return
      }
      if (i.purpose !== 'login') {
        if (window.opener) {
          const challenge = await challengeOf(i.verifier)
          if (!live || readIntent()?.verifier !== i.verifier) return
          window.opener.postMessage(
            { type: 'rchat-sso-return', challenge, search },
            location.origin
          )
          clearIntent(i)
          window.close()
        } else if (deliverReturn(search, i.origin)) {
          router.replace(i.back)
        }
        return
      }
      if ('error' in result) {
        clearIntent(i)
        setError(errorText(result.error))
        return
      }
      const shown = client.shown()
      const existing = client
        .live()
        .find(
          a =>
            a.conn.origin === i.origin &&
            (i.username
              ? (a.credentialTarget ?? a.store.getState().me?.username) === i.username
              : a === shown && !a.credentialTarget && !a.store.getState().me)
        )
      const account = existing ?? createSavedSession(i.origin, i.username ?? undefined)
      if (!existing) temporary.current = account
      pending.current = { intent: i, account, code: result.code }
      void exchange()
    })
    return () => {
      live = false
      mounted.current = false
      if (pending.current) clearIntent(pending.current.intent)
      pending.current = null
      releaseTemporary()
    }
    // Startup consumes the callback once. Username retries reuse the captured account and code.
  }, [])
  const submit = (e: FormEvent) => {
    e.preventDefault()
    if (!busy && name.trim()) void exchange(name.trim())
  }
  return (
    <Surface tone="plain" radius="none" pad="xl">
      <Stack as="main" gap="lg" place="mx-auto w-full max-w-md">
        {challenge ? (
          <SecondFactorStep
            pending={challenge}
            finish={(body, current) => exchange(undefined, body, current)}
            back={message => {
              const i = pending.current?.intent
              if (i) clearIntent(i)
              pending.current = null
              setChallenge(null)
              releaseTemporary()
              if (message) setError(message)
              else router.replace('/login/')
            }}
          />
        ) : picker ? (
          <Stack as="form" gap="md" onSubmit={submit}>
            <h1>Pick a username</h1>
            <p>
              {picker.reason === 'taken'
                ? 'That name is taken.'
                : 'Choose a name for your account.'}
            </p>
            <label>
              Username
              <TextField
                value={name}
                maxLength={NAME_MAX}
                onChange={e => setName(e.target.value)}
                autoComplete="username"
                required
                named="outside"
              />
            </label>
            <Button type="submit" variant="filled" size="md" disabled={busy || !name.trim()}>
              Continue
            </Button>
          </Stack>
        ) : (
          !error && <p>Signing in…</p>
        )}
        {error && <p role="alert">{error}</p>}
        {retry && (
          <Button
            size="md"
            disabled={busy}
            onClick={async () => {
              const owner = createSavedSession(retry.origin, retry.username ?? undefined)
              setBusy(true)
              try {
                const signedOut =
                  retry.confirm && retry.username
                    ? confirmationLoginGuard(owner, retry.username)
                    : undefined
                const current = () =>
                  mounted.current &&
                  (!signedOut || (signedOut() && time().now() - retry.at < INTENT_TTL_MS))
                if (
                  !current() ||
                  (retry.confirm &&
                    !(await owner.store.getState().loadInstance(current, 'no-store')))
                )
                  throw Error(errorText('expired'))
                await beginLogin(
                  owner,
                  retry.forward ? { forward: retry.provider } : retry.provider,
                  retry.back,
                  retry.username,
                  intent => {
                    if (!current()) return false
                    restarted.current = intent
                    return true
                  },
                  retry.confirm
                )
              } catch (e) {
                setError(e instanceof Error ? e.message : errorText('failed'))
              } finally {
                owner.store.dispose()
                setBusy(false)
              }
            }}
          >
            Restart sign-in as {retry.username}
          </Button>
        )}
        {(error || picker) && (
          <a
            href="/login/"
            onClick={() => {
              if (restarted.current) clearIntent(restarted.current)
              if (pending.current) clearIntent(pending.current.intent)
            }}
          >
            Back to sign in
          </a>
        )}
      </Stack>
    </Surface>
  )
}
