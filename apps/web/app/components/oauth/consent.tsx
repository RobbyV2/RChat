'use client'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { AuthorizationRequest, AuthorizationDecision } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { accountHistoryState, routeOwnerFor } from '../../lib/client/account_paths'
import { client } from '../../lib/client/client'
import { heldLinkSession, linkChoice } from '../../lib/client/instance_links'
import { useAccount, useStore } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import {
  accountPreference,
  accountSelection,
  approval,
  automaticDecision,
  checkedReturn,
} from '../../lib/identity/authorization'
import { needsStepUp, returnLine } from '../../lib/identity/consent'
import type { PermissionChoice } from '../../lib/identity/device'
import { setupRequired } from '../../lib/identity/protections'
import { ownInstance, readLocal, writeLocal } from '../../lib/instances'
import { loadPermissionRules } from '../../lib/perms_load'
import { openInBrowser } from '../../lib/platform'
import { inShell } from '../../lib/platform/desktop'
import { time } from '../../lib/platform/time'
import { errorText } from '../../lib/slices/ctx'
import { restoreTheme, restoreStreamer } from '../../lib/start'
import { accountPath } from '../../lib/view'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, ButtonLink } from '../controls'
import { Covered } from '../covered'
import { SetupGate } from '../guided_setup'
import { Stack, Row, Surface } from '../layout'
import { Loaded, useAccountRequest, useAction, useRequest } from '../loaded'
import { SignInLinks } from '../sso/sign_in_methods'
import { SlowCheckDialog } from '../trust/slow_confirm'
import { FieldError, Masked } from '../ui'
import { AccountPicker } from './account_picker'
import { ReportApplication } from './report_application'
import { ApplicationIdentity, ApplicationPermissions } from './application_permissions'
import { JoinPicker, selectedJoins } from './server_picker'

function useVisibleDelay() {
  const [ready, enable] = useState(false)
  useEffect(() => {
    let cancel: (() => void) | undefined
    function begin() {
      cancel?.()
      enable(false)
      if (document.visibilityState === 'visible') cancel = time().after(1000, () => enable(true))
    }
    begin()
    document.addEventListener('visibilitychange', begin)
    return () => {
      cancel?.()
      document.removeEventListener('visibilitychange', begin)
    }
  }, [])
  return ready
}

type TestReturn = { clientId: string; complete(address: string): Promise<void> }
type ConsentRoute = { handle: string; chosen: boolean; choose(): void; trial?: TestReturn }
function Consent({
  request,
  handle,
  chosen,
  choose,
  trial,
}: ConsentRoute & { request: AuthorizationRequest }) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const username = me?.username
  const { origin } = account.conn
  const application = request.application
  const preference = accountPreference(origin, application.id)
  const held = linkChoice(account, origin).users
  const options = accountSelection(held, username, request.login_hint, readLocal(preference))
  const pick = !chosen ? options.selected : username
  const switching = !!pick && pick !== username
  const [remember, setRemember] = useState(
    () => !trial && !!username && options.remembered === username
  )
  const [choice, change] = useState<PermissionChoice>({
    scopes: request.selected_scopes,
    servers: request.selected_servers,
    webhook: null,
  })
  const [joinChoice, changeJoins] = useState({ named: request.join_servers, only: false, text: '' })
  const joins = selectedJoins(request.join_servers, joinChoice)
  const [confirm, setConfirm] = useState(false)
  const [done, finish] = useState(false)
  const { run, error, busy } = useAction()
  const heading = useRef<HTMLHeadingElement>(null)
  const mounted = useRef(false)
  const started = useRef(false)
  const visible = useVisibleDelay()
  const path = '/authorize/' + handle + '/'
  const shown = client.shownVersion()
  const mark = account.lifetime.sessionMark()
  const current = () =>
    mounted.current &&
    client.shown() === account &&
    client.shownVersion() === shown &&
    account.lifetime.sessionMark() === mark &&
    account.store.getState().me?.username === username &&
    account.conn.origin === origin
  useLayoutEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const select = async (next: AccountSession | null, user?: string) => {
    if (!current()) return
    if (!next || next.conn.origin !== origin)
      throw new Error('Sign in with an account on this site.')
    await next.store.getState().bootstrap(false)
    if (!current()) return
    const state = next.store.getState()
    if (
      next.conn.origin !== origin ||
      !state.me ||
      state.guest ||
      state.authExpired ||
      state.signedOut ||
      (user && user !== state.me.username)
    )
      throw new Error('Sign in again to use this account.')
    if (!client.show(next, 'none')) throw new Error('This account is unavailable.')
    window.history.replaceState(
      accountHistoryState(next, window.history.state),
      '',
      accountPath(path, routeOwnerFor(next))
    )
  }
  const submit = async (body: AuthorizationDecision, interactive = false) => {
    if (!current()) return
    if (
      interactive &&
      body.approve &&
      (!visible || document.visibilityState !== 'visible' || !me || setupRequired(me))
    )
      throw new Error('Review the request again before approving.')
    const result = await sendTo(
      account,
      ask.call(ops.decide_authorization, { path: { handle }, body })
    )
    if (!current()) return
    const address = checkedReturn(result.redirect_to, request.redirect_host)
    if (trial) return trial.complete(address)
    if (body.approve && interactive && username) writeLocal(preference, remember ? username : null)
    if (inShell()) {
      await openInBrowser(address)
      if (current()) finish(true)
    } else window.location.replace(address)
  }
  const auto = automaticDecision(request, !!me, options.mustChoose)
  const silent = request.prompts.includes('none')
  const automatic = !chosen && !!auto && (silent || (!setupRequired(me) && !switching))
  useEffect(() => {
    if (started.current) return
    if (automatic && auto && (!switching || options.mustChoose)) {
      started.current = true
      void run(() => submit(auto), { text: errorText })
    } else if (switching) {
      started.current = true
      void run(() => select(heldLinkSession(origin, pick), pick), { text: errorText })
    } else heading.current?.focus()
  }, [])
  if (done) return <p role="status">Continue in your browser.</p>
  if ((automatic || switching) && !error) return <p role="status">Checking this sign-in…</p>
  if (silent && error) return <FieldError message={error} />
  const allow = () => {
    if (!visible || !me || document.visibilityState !== 'visible') return
    if (request.reauthenticate || needsStepUp(choice.scopes)) setConfirm(true)
    else void run(() => submit(approval(choice, joins, remember), true), { text: errorText })
  }
  const blocked =
    (!joins && choice.scopes.includes('servers.join')) ||
    (!choice.webhook && choice.scopes.includes('webhook.incoming'))
  return (
    <SetupGate>
      <Stack gap="lg">
        <h1 tabIndex={-1} ref={heading} className="text-xl font-semibold">
          Sign in with RChat
        </h1>
        <ApplicationIdentity application={application} />
        <p className="break-words">
          <Covered what="address">{returnLine(request.redirect_host)}</Covered>
        </p>
        <Stack as="fieldset" gap="lg" disabled={busy || confirm}>
          {!trial && (
            <AccountPicker
              users={options.users}
              username={username}
              back={path}
              select={(next, user) => {
                choose()
                void run(() => select(next, user), { text: errorText })
              }}
              remember={remember}
              rememberAccount={setRemember}
            />
          )}
          {!trial && !inShell() && origin === ownInstance()?.origin && (
            <ButtonLink place="self-start" href={'rchat://' + new URL(origin).host + path}>
              Open in the app
            </ButtonLink>
          )}
          {me && (
            <ApplicationPermissions
              available={request.scopes}
              optional={request.optional_scopes}
              choice={choice}
              change={change}
              isAdmin={me.is_site_admin}
            />
          )}
          {me && choice.scopes.includes('servers.join') && (
            <JoinPicker
              suggestions={request.join_servers}
              choice={joinChoice}
              change={changeJoins}
            />
          )}
          <Row wrap gap="sm">
            {application.homepage_url && (
              <ButtonLink href={application.homepage_url} target="_blank" rel="noopener noreferrer">
                Website
              </ButtonLink>
            )}
            {application.privacy_url && (
              <ButtonLink href={application.privacy_url} target="_blank" rel="noopener noreferrer">
                Privacy policy
              </ButtonLink>
            )}
            {application.terms_url && (
              <ButtonLink href={application.terms_url} target="_blank" rel="noopener noreferrer">
                Terms
              </ButtonLink>
            )}
            <ReportApplication application={application} />
          </Row>
        </Stack>
        {error && <FieldError message={error} />}
        {confirm ? (
          <SignInLinks>
            {(links, list) => (
              <Stack
                gap="sm"
                onKeyDownCapture={e => {
                  if (e.key === 'Enter') e.preventDefault()
                }}
              >
                {list.notice}
                <ReAuthPrompt
                  purpose="application_consent"
                  context={application.id}
                  links={links ?? []}
                  onBody={proof => submit(approval(choice, joins, remember, proof), true)}
                />
                <Button onClick={() => setConfirm(false)}>Back</Button>
              </Stack>
            )}
          </SignInLinks>
        ) : (
          <Surface
            radius="none"
            pad="sm"
            gap="none"
            safe="bottom"
            tone="plain"
            look="bg-surface"
            place="sticky bottom-0"
          >
            <Row wrap gap="sm" justify="end">
              <Button
                size="md"
                disabled={busy}
                onClick={() => void run(() => submit({ approve: false }), { text: errorText })}
              >
                Cancel
              </Button>
              {me && (
                <Button
                  size="md"
                  variant="filled"
                  disabled={!visible || busy || blocked}
                  onKeyDown={e => {
                    if (e.key === 'Enter') e.preventDefault()
                  }}
                  onClick={allow}
                >
                  Allow <Masked text={application.name} />
                </Button>
              )}
            </Row>
          </Surface>
        )}
      </Stack>
    </SetupGate>
  )
}

function RequestPage(route: ConsentRoute) {
  const user = useStore(s => s.me?.username)
  const restricted = useStore(s => setupRequired(s.me))
  const request = useAccountRequest(
    () => ask.call(ops.authorization_request, { path: { handle: route.handle } }),
    [route.handle, user, restricted]
  )
  return (
    <Loaded load={request} what="the sign-in request">
      {review =>
        route.trial &&
        (review.application.id !== route.trial.clientId ||
          review.redirect_host !== '127.0.0.1' ||
          !review.prompts.includes('consent')) ? (
          <FieldError message="The test request changed. Start a new test." />
        ) : (
          <Consent key={user ?? ''} request={review} {...route} />
        )
      }
    </Loaded>
  )
}

export function TestConsent({ handle, trial }: { handle: string; trial: TestReturn }) {
  return <RequestPage handle={handle} trial={trial} chosen choose={() => {}} />
}

export function ConsentPage({ handle }: { handle: string }) {
  const account = useAccount()
  const [chosen, choose] = useState(false)
  const ready = useRequest(async () => {
    if (!inShell() && account.conn.origin !== ownInstance()?.origin)
      throw new Error('Open this request on its RChat site.')
    restoreTheme(account)
    restoreStreamer(account)
    await Promise.all([loadPermissionRules(), account.store.getState().bootstrap(false)])
    return true
  }, [account])
  return (
    <Stack as="main" gap="none" place="h-app overflow-y-auto overscroll-contain" look="safe-x">
      <SlowCheckDialog />
      <Surface tone="plain" radius="lg" pad="lg" gap="md" place="w-full max-w-lg self-center">
        <Loaded load={ready} what="your account">
          {() => (
            <RequestPage
              key={account.renderKey}
              handle={handle}
              chosen={chosen}
              choose={() => choose(true)}
            />
          )}
        </Loaded>
      </Surface>
    </Stack>
  )
}
