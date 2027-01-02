'use client'
import { hasAuthenticator } from '../../lib/identity/protections'
import { ask, asked, known, ops, sendTo } from '../../lib/asks'
import { Button, TextField } from '../controls'
import { Loaded, useAccountRequest } from '../loaded'
import { statusOf } from '../../lib/api_errors'
import {
  recentConfirmation,
  takeRecentConfirmation,
  watchProviderConfirmation,
} from '../../lib/provider_confirmation'
import { useRef, useState } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { phraseProof } from './proof'
import { beginPopup, errorText as popupText, type SsoErrorCode } from '../../lib/sso'
import { errorText } from '../../lib/store'
import type { LinkedProvider, ReAuthBody } from '../../lib/types'
import { SecondProof } from '../settings/security/code_field'
import { PhraseInput } from './phrase_input'
import { Stack } from '../layout'
import { FieldError } from '../ui'
import { useConfirmation } from '../sso/use_confirmation'

export const useHasBackupPhrase = (checkPhrase: boolean) =>
  useAccountRequest(
    () =>
      checkPhrase ? asked(ask.call(ops.recovery_status, {}), status => status.set) : known(false),
    [checkPhrase]
  )

const confirmationError = (e: unknown) =>
  typeof e === 'string' ? (popupText(e as SsoErrorCode) ?? e) : errorText(e)
type Way = 'password' | 'idp' | 'phrase'
export function ReAuthPrompt({
  purpose,
  context = '',
  links,
  ways = ['password', 'idp', 'phrase'],
  onBody,
}: {
  purpose:
    | 'set'
    | 'remove'
    | 'link_idp'
    | 'unlink_idp'
    | 'set_password'
    | 'totp_on'
    | 'totp_off'
    | 'recovery_codes'
    | 'admin_two_factor'
    | 'admin_more_time'
    | 'staff_view'
    | 'site_admins'
    | 'domains'
    | 'fed_trust'
    | 'fed_distrust'
    | 'server_share'
    | 'fed_room_stop'
    | 'delete_account'
    | 'sign_out_sessions'
    | 'personal_token'
    | 'approve_device_sign_in'
    | 'application_consent'
    | 'application_secret'
    | 'seal-data'
    | 'seal-setting'
    | 'keys-saved'
    | 'rotate-keys'
    | 'rotate_e2ee_identity'
    | 'revoke_device'
    | 'p2p-data'
  context?: string
  links: Pick<LinkedProvider, 'provider' | 'name'>[]
  ways?: Way[]
  onBody(body: ReAuthBody): Promise<void>
}) {
  const acct = useAccount(),
    current = useConfirmation()
  const me = useStore(s => s.me),
    auth = useStore(s => s.instance?.auth)
  const proof = useStore(s => s.providerConfirmation)
  const checkPhrase = ways.includes('phrase')
  const [phraseOpen, setPhraseOpen] = useState(false)
  const [words, setWords] = useState<string[] | null>(null)
  const [second, setSecond] = useState<ReAuthBody | null>(null)
  const needCode = hasAuthenticator(me) || purpose === 'totp_off' || purpose === 'recovery_codes'
  const [password, setPassword] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false),
    pending = useRef(false)
  const phrase = useHasBackupPhrase(checkPhrase)
  const confirm = async (
    get: () => Promise<ReAuthBody>,
    freshProvider?: string,
    combined = false
  ) => {
    if (!current() || pending.current || (needCode && !second && !combined)) return
    pending.current = true
    setBusy(true)
    setError(null)
    let unwatch: (() => void) | undefined
    try {
      const body = await get()
      if (!current()) return
      if (freshProvider) unwatch = watchProviderConfirmation(acct, freshProvider, current)
      if (needCode && body.phrase && second?.recovery_code)
        throw new Error('Use your authenticator code with a backup phrase.')
      await onBody(needCode ? { ...body, ...second } : body)
    } catch (e) {
      if (freshProvider && current()) {
        if (unwatch && statusOf(e) === 401 && (e as Error).message === 'Unauthorized') {
          acct.store.getState().expireSession()
        } else if (e === 'expired' || (unwatch && statusOf(e) === 401)) {
          // The callback and the socket's revocation check can arrive in either order.
          unwatch ??= watchProviderConfirmation(acct, freshProvider, current)
          await acct.store.getState().checkSession()
        }
      }
      if (current()) setError(confirmationError(e))
    } finally {
      unwatch?.()
      pending.current = false
      if (current()) setBusy(false)
    }
  }
  if (!me) return null
  const pair =
    needCode &&
    phraseOpen &&
    !second &&
    ways.includes('password') &&
    !me.password_temporary &&
    me.has_password !== false
  const wordPassword = me.password_kind === 'words'
  return (
    <Stack as="fieldset" disabled={busy} gap="md">
      <legend>Confirm your identity</legend>
      {needCode && <SecondProof onChange={setSecond} />}
      {ways.includes('password') && !me.password_temporary && me.has_password !== false && (
        <>
          <TextField
            type="password"
            label={wordPassword ? 'Current 7 words' : 'Current password'}
            labelShown={false}
            placeholder={wordPassword ? 'Current 7 words in order' : 'Current password'}
            autoComplete="current-password"
            value={password}
            onChange={e => setPassword(e.target.value)}
          />
          <Button
            variant="filled"
            size="md"
            type="button"
            disabled={!password || (needCode && !second && !(pair && words))}
            onClick={() =>
              void confirm(
                async () => {
                  const typed = wordPassword
                    ? { words: password.trim().split(/\s+/) }
                    : { password }
                  return pair && words
                    ? {
                        ...typed,
                        phrase: await phraseProof(
                          acct,
                          me.username,
                          words,
                          purpose,
                          context,
                          current
                        ),
                      }
                    : typed
                },
                undefined,
                pair
              )
            }
          >
            {pair ? 'Confirm password and backup phrase' : 'Confirm password'}
          </Button>
        </>
      )}
      {ways.includes('idp') &&
        links
          .filter(
            l =>
              proof &&
              recentConfirmation(acct, l.provider) &&
              auth?.providers.some(p => p.id === l.provider)
          )
          .map(({ provider, name }) => (
            <Button
              key={provider}
              type="button"
              disabled={needCode && !second}
              onClick={() =>
                void confirm(async () => ({
                  idp: { provider, code: takeRecentConfirmation(acct, provider).code },
                }))
              }
            >
              Confirm with recent {name} sign-in
            </Button>
          ))}
      {ways.includes('idp') &&
        links
          .filter(l => auth?.providers.some(p => p.id === l.provider))
          .map(({ provider, name }) => (
            <Button
              key={provider}
              type="button"
              disabled={needCode && !second}
              onClick={() =>
                void confirm(async () => {
                  const { ticket } = await sendTo(
                    acct,
                    ask.call(ops.ticket, { body: { provider, purpose: 'reauth' } })
                  )
                  if (!current()) throw new Error('Sign-in expired')
                  const { code } = await beginPopup(acct, provider, 'reauth', ticket, current)
                  return { idp: { provider, code } }
                }, provider)
              }
            >
              Sign in with {name}
            </Button>
          ))}
      <Loaded load={phrase} skeleton={null} what="whether a backup phrase is set">
        {hasPhrase =>
          hasPhrase &&
          (phraseOpen ? (
            <>
              <PhraseInput label="Current backup phrase" onWords={setWords} />
              {pair && <p>Enter your password and backup phrase to confirm without a code.</p>}
              {!pair && (
                <Button
                  variant="filled"
                  size="md"
                  type="button"
                  disabled={!words || (needCode && !second)}
                  onClick={() =>
                    void confirm(async () => {
                      return {
                        phrase: await phraseProof(
                          acct,
                          me.username,
                          words!,
                          purpose,
                          context,
                          current
                        ),
                      }
                    })
                  }
                >
                  Confirm backup phrase
                </Button>
              )}
            </>
          ) : (
            <Button type="button" onClick={() => setPhraseOpen(true)}>
              Use backup phrase
            </Button>
          ))
        }
      </Loaded>
      <FieldError message={error} />
    </Stack>
  )
}
