'use client'
import { accountLabel, instanceAddress } from '../lib/names'
import { Name } from './name'
import { Button, Chip, CheckRow } from './controls'
import { ActionGrid, Stack, Surface } from './layout'
import { lazy, Suspense, useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { ArrowRight } from 'lucide-react'
import { useAccount, useStore } from '../lib/client/react'
import { switcherSession } from '../lib/client/switch_actor'
import { allowsAccountOrigin } from '../lib/client/hosted_policy'
import { restoreStreamer } from '../lib/start'
import { registrationOffer } from '../lib/registration'
import { NAME_MAX, charCount } from '../lib/rules'
import type { RouteOwner } from '../lib/view'
import type { AvatarKind } from '../lib/types'
import type { AccountSession } from '../lib/client/session'
import type { PassKind } from '../lib/password'
import { parseTrustInfo } from '../lib/trust/policy'
import { showPasswordForm } from '../lib/sso'
import { RegistrationCodeStep, RegistrationNotice, type CheckedCode } from './registration_code'
import { ProviderButtons } from './sso/provider_buttons'
import { AvatarPicker } from './avatar_picker'
import { AccountWords, PassSwitch } from './word_grid'
import { FieldError } from './ui'
import { fieldLabelLook, signInFieldLook } from '../lib/controls'
import { SecondFactorStep, type PendingSignIn } from './second_factor_step'
import { SignInCheck } from './trust/solve_progress'
import { offersBackups } from '../lib/p2p/backup'
import { time } from '../lib/platform/time'
function movedSession(item: { origin: string; username: string }) {
  if (!allowsAccountOrigin(item.origin)) return null
  const session = switcherSession(item)
  const state = session?.store.getState()
  return state?.me?.username === item.username &&
    !state.guest &&
    !state.authExpired &&
    !state.signedOut
    ? session
    : null
}

const RecoverAccount = lazy(() =>
  import('./backup_phrase/recover').then(m => ({ default: m.RecoverAccount }))
)
const MoveDialog = lazy(() => import('./move/move_dialog').then(m => ({ default: m.MoveDialog })))
type Mode = 'login' | 'register'
const inputBase = signInFieldLook
const inputCls = `${inputBase} edge-outline focus-visible:edge-primary`
export function SignInStep({
  owner = null,
  missing = false,
  selectAccount,
  onSuccess,
  initialCode,
  adding = false,
  back = '/',
}: {
  owner?: RouteOwner | null
  missing?: boolean
  selectAccount?: (user: string | null, mode: Mode | 'guest') => AccountSession | null
  onSuccess: (account: AccountSession) => void
  back?: string
  initialCode?: string
  adding?: boolean
}) {
  const account = useAccount()
  const error = useStore(s => s.error)
  const setError = useStore(s => s.setError)
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const instance = useStore(s => s.instance)
  const auth = instance?.auth
  const trust = parseTrustInfo(instance)
  const site = useStore(s => s.settings)
  const guestsEnabled = site.guests_enabled
  const recovery = site.backup_phrase
  const [recovering, setRecovering] = useState(false)
  const [moving, setMoving] = useState(false)
  const movesOn = site.device_move !== false
  const e2eeOn = site.e2ee === true
  const [shared, setShared] = useState(false)

  const [picked, setMode] = useState<Mode>(initialCode === undefined ? 'login' : 'register')
  const [enterCode, setEnterCode] = useState(initialCode !== undefined && initialCode !== '')
  const [checked, setChecked] = useState<CheckedCode | null>(null)
  const [linkedCode, setLinkedCode] = useState(initialCode ?? '')
  const signupPage = initialCode !== undefined
  const offer = registrationOffer(site, auth, signupPage)
  const signup = offer !== 'closed'
  const needsCode = offer === 'codes'
  const mode: Mode = signup ? picked : 'login'
  const passwordEnabled =
    mode === 'register' ||
    showPasswordForm(auth, typeof window === 'undefined' ? '' : window.location.search)
  const checking = mode === 'register' && !checked && (needsCode || enterCode)
  const [username, setUsername] = useState(owner?.username ?? '')
  const [passKind, setPassKind] = useState<PassKind>('text')
  const [password, setPassword] = useState('')
  const [selected, setSelected] = useState<string[]>([])
  const [avatarKind, setAvatarKind] = useState<AvatarKind>('identicon')
  const [avatarColor, setAvatarColor] = useState('#6750a4')
  const [pending, setPending] = useState<PendingSignIn | null>(null)
  const [busy, setBusy] = useState(false)
  const [nameError, setNameError] = useState<string | null>(null)
  const nameId = useId()

  // The check for the typed username starts once the name has been still a moment, so it is
  // usually done before the button is pressed.
  useEffect(() => {
    const name = username.trim()
    if (checking || !name || !passwordEnabled) return
    return time().after(600, () => account.conn.trust.prefetch(name))
  }, [account, username, passwordEnabled, checking])

  useEffect(() => {
    restoreStreamer(account)
    if (!owner && new URLSearchParams(window.location.search).get('mode') === 'register')
      setMode('register')
  }, [account, owner])

  const submit = async (e: FormEvent) => {
    e.preventDefault()
    if (busy || checking) return
    if (missing) {
      setError('Connect to an RChat instance first')
      return
    }
    setError(null)
    setNameError(null)
    const name = username.trim()
    if (owner && owner.username !== name.toLowerCase()) return
    if (!name) {
      setNameError('Enter a username')
      return
    }
    if (mode === 'register' && charCount(name) > NAME_MAX) {
      setNameError(`Usernames can be at most ${NAME_MAX} characters`)
      return
    }
    if (mode === 'register' && name.includes('@')) {
      setNameError("Usernames can't contain @")
      return
    }
    if (passKind === 'words' && selected.length !== 7) {
      setError('Pick 7 words in order')
      return
    }
    if (mode === 'register' && passKind === 'text' && !password) {
      setError('Enter a password')
      return
    }
    const target = selectAccount ? selectAccount(name.toLowerCase(), mode) : account
    if (!target) return
    const { login, register, e2eeSharedNext } = target.store.getState()
    e2eeSharedNext(e2eeOn && shared)
    setBusy(true)
    const cred = passKind === 'text' ? { password } : { words: selected }
    if (mode === 'login') {
      const origin = target.conn.origin
      let challenged = false
      await login(
        { username: name, ...cred },
        step => {
          challenged = true
          if (!mounted.current || target.conn.origin !== origin) return
          setBusy(false)
          setPassword('')
          setSelected([])
          setPending({
            step,
            username: step.username ?? name.toLowerCase(),
            target,
            origin,
            shared,
            mark: target.lifetime.sessionMark(),
          })
        },
        shared
      )
      if (challenged) return
    } else {
      const failed = await register({
        username: name,
        ...cred,
        avatar_kind: avatarKind,
        ...(checked ? { code: checked.code } : {}),
        ...(avatarKind === 'color' ? { avatar_color: avatarColor } : {}),
      })
      if (failed?.field === 'username') setNameError(failed.message)
      else if (failed) setError(failed.message)
    }
    if (!mounted.current) return
    setBusy(false)
    const state = target.store.getState()
    if (state.me) onSuccess(target)
    else if (target !== account && state.error) setError(state.error)
  }

  if (pending)
    return (
      <SecondFactorStep
        pending={pending}
        onSuccess={onSuccess}
        back={message => {
          setError(message ?? null)
          setPending(null)
        }}
      />
    )

  if (recovering)
    return (
      <Suspense fallback={<p>Loading account recovery…</p>}>
        <RecoverAccount
          initial={username}
          locked={!!owner}
          select={name => (selectAccount ? selectAccount(name, 'login') : account)}
          back={() => setRecovering(false)}
          challenge={step => {
            setRecovering(false)
            setPending(step)
          }}
          success={onSuccess}
        />
      </Suspense>
    )

  const tab = (value: Mode, label: string) => (
    <Chip
      disabled={busy}
      onClick={() => {
        setMode(value)
        if (value === 'login') {
          setLinkedCode('')
          setChecked(null)
          setEnterCode(false)
        }
        setError(null)
        setNameError(null)
      }}
      on={mode === value}
      plain
    >
      <span className="min-w-0 wrap-anywhere">{label}</span>
    </Chip>
  )

  return (
    <>
      {signupPage && !signup && (
        <p role="status" className="text-sm text-on-surface-variant">
          Password sign-ups are closed on{' '}
          <Name of={instanceAddress(account.conn.host)} look="wrap-anywhere" />.
        </p>
      )}
      {signup && !owner && (
        <ActionGrid label="Sign in or create an account">
          {tab('login', 'Log in')}
          {tab('register', 'Create account')}
        </ActionGrid>
      )}
      {!missing && auth && mode === 'login' && (!owner || owner.username !== null) && (
        <ProviderButtons
          account={account}
          providers={auth.providers}
          proxy={trust?.forwardAuth ? (trust.forwardName ?? 'proxy') : undefined}
          clientReturn={auth.client_return === true}
          back={back}
          username={owner?.username ?? null}
          divider={passwordEnabled}
          onSuccess={onSuccess}
        />
      )}
      {checking && (
        <RegistrationCodeStep
          initial={linkedCode}
          required={needsCode}
          onChecked={value => {
            setLinkedCode('')
            setChecked(value)
            setError(null)
          }}
          onSkip={() => {
            setLinkedCode('')
            setEnterCode(false)
            setError(null)
          }}
        />
      )}
      {mode === 'register' &&
        !checking &&
        (checked ? (
          <RegistrationNotice
            checked={checked}
            disabled={busy}
            change={() => {
              setChecked(null)
              setEnterCode(true)
              setError(null)
            }}
          />
        ) : (
          <Button
            place="self-start"
            disabled={busy}
            onClick={() => {
              setEnterCode(true)
              setError(null)
            }}
          >
            Have a registration code?
          </Button>
        ))}
      {passwordEnabled && !checking && (!owner || owner.username !== null) && (
        <Stack as="form" gap="lg" onSubmit={submit}>
          <Stack gap="none">
            <Stack as="label" gap="2xs">
              <span className={fieldLabelLook}>Username</span>
              <input
                readOnly={!!owner}
                value={username}
                onChange={e => {
                  setUsername(e.target.value)
                  setSelected([])
                  setNameError(null)
                }}
                autoFocus
                autoComplete="username"
                aria-invalid={nameError !== null}
                aria-describedby={nameError ? nameId : undefined}
                className={nameError ? `${inputBase} edge-error` : inputCls}
              />
            </Stack>
            <FieldError id={nameId} message={nameError} />
          </Stack>
          <PassSwitch value={passKind} onChange={setPassKind} />
          {passKind === 'text' ? (
            <Stack as="label" gap="2xs">
              <span className={fieldLabelLook}>Password</span>
              <input
                type="password"
                value={password}
                onChange={e => setPassword(e.target.value)}
                onFocus={() => account.conn.trust.prefetch(username)}
                autoComplete={mode === 'login' ? 'current-password' : 'new-password'}
                className={inputCls}
              />
            </Stack>
          ) : username.trim() ? (
            <AccountWords
              username={username.trim()}
              selected={selected}
              onChange={setSelected}
              delayMs={300}
            />
          ) : (
            <p className="text-sm text-on-surface-variant">
              Type a username to see its 20 words, then pick 7 in order.
            </p>
          )}
          {mode === 'register' && (
            <AvatarPicker
              username={username}
              kind={avatarKind}
              color={avatarColor}
              onKind={setAvatarKind}
              onColor={setAvatarColor}
            />
          )}
          {e2eeOn && (
            <CheckRow
              data-e2ee-shared
              checked={shared}
              onChange={setShared}
              label="Shared computer"
            />
          )}
          {error && (
            <Surface as="p" tone="error" radius="md" pad="md">
              <span className="text-sm wrap-anywhere">
                {adding && <Name of={instanceAddress(account.conn.host)} after=": " />}
                {error}
              </span>
            </Surface>
          )}
          <Button type="submit" variant="filled" size="md" disabled={busy}>
            {mode === 'login' ? 'Log in' : 'Create account'}
          </Button>
          <SignInCheck origin={account.conn.origin} />
          {recovery && mode === 'login' && (
            <Button
              disabled={busy}
              onClick={() => {
                setPassword('')
                setSelected([])
                setError(null)
                setRecovering(true)
              }}
            >
              Recover with a backup phrase
            </Button>
          )}
        </Stack>
      )}
      {(!owner || owner.username === null) && guestsEnabled && !missing && (
        <Button
          size="md"
          disabled={busy}
          onClick={async () => {
            const target = selectAccount ? selectAccount(null, 'guest') : account
            if (!target) return
            setBusy(true)
            await target.store.getState().enterGuest()
            if (!mounted.current) return
            setBusy(false)
            if (target.store.getState().guest) onSuccess(target)
          }}
        >
          {adding ? 'Browse as a guest' : 'Continue as a guest'} <ArrowRight size={16} />
        </Button>
      )}
      {!missing && mode === 'login' && site.p2p && (
        <p className="text-sm text-on-surface-variant">
          After login, choose Transfer P2P on Home to use Sync config, an encrypted file
          {offersBackups({ settings: site, instance })
            ? ', a P2P phrase or a site backup.'
            : ' or a P2P phrase.'}
        </p>
      )}
      {account && !missing && movesOn && (
        <Button size="md" disabled={busy} onClick={() => setMoving(true)}>
          Move from another device
        </Button>
      )}
      {moving && (
        <Suspense fallback={<p role="status">Opening device transfer…</p>}>
          <MoveDialog
            initial="new"
            onDismiss={() => setMoving(false)}
            afterMove={item =>
              item.origin === account.conn.origin &&
              (!owner || owner.username === item.username) ? (
                <Button
                  key={item.id}
                  variant="filled"
                  onClick={() => {
                    const target = movedSession(item)
                    setMoving(false)
                    if (target) onSuccess(target)
                    else setError('That account is no longer signed in.')
                  }}
                >
                  Continue as <Name of={accountLabel(item.username)} />
                </Button>
              ) : null
            }
          />
        </Suspense>
      )}
    </>
  )
}
