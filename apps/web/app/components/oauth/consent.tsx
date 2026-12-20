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
import { EncryptedAccessPicker, useApplicationChoices } from './encrypted_access'
import { approveApplication } from '../../lib/e2ee/applications'
import { chatSelection } from '../../lib/identity/encrypted_access'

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
  const encrypted = choice.scopes.includes('encrypted.read')
  const sendEncrypted = choice.scopes.includes('encrypted.send')
  const choices = useApplicationChoices(encrypted && !!me && !switching)
  const [selectedChats, setSelectedChats] = useState<string[]>([])
  const selection = chatSelection(choices, selectedChats)
  const encryptedBlocked =
    (sendEncrypted && !encrypted) ||
    (encrypted && (!request.e2ee_device || selection.kind === 'blocked'))
  const [resume, setResume] = useState<(() => Promise<void>) | null>(null)
  const [joinChoice, changeJoins] = useState({ named: request.join_servers, only: false, text: '' })
  const joins = selectedJoins(request.join_servers, joinChoice)
  const [confirm, setConfirm] = useState(false)
  const [done, finish] = useState(false)
  const { run, error, busy } = useAction()
  const heading = useRef<HTMLHeadingElement>(null)
  const confirmation = useRef<HTMLElement>(null)
  useLayoutEffect(() => {
    if (confirm) confirmation.current?.focus()
  }, [confirm])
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
  const redirect = async (address: string) => {
    if (!current()) return
    if (trial) return trial.complete(address)
    if (inShell()) {
      await openInBrowser(address)
      if (current()) finish(true)
    } else window.location.replace(address)
  }
  const submit = async (body: AuthorizationDecision, interactive = false) => {
    if (!current()) return
    if (
      interactive &&
      body.approve &&
      (!visible ||
        document.visibilityState !== 'visible' ||
        !me ||
        setupRequired(me) ||
        encryptedBlocked)
    )
      throw new Error('Review the request again before approving.')
    const result = await sendTo(
      account,
      ask.call(ops.decide_authorization, { path: { handle }, body })
    )
    if (!current()) return
    const address = checkedReturn(result.redirect_to, request.redirect_host)
    if (body.approve && interactive && username && !trial)
      writeLocal(preference, remember ? username : null)
    if (
      interactive &&
      body.approve &&
      body.scopes?.includes('encrypted.read') &&
      request.e2ee_device &&
      result.encrypted_review &&
      selection.kind === 'ready'
    ) {
      try {
        await approveApplication(
          account,
          result.encrypted_review,
          { id: application.id, name: application.name },
          request.e2ee_device,
          selection.groups
        )
      } catch {
        // Consent is single use. Keep the checked return address so the person can finish
        // sign-in and review the pending application on an approved device.
        if (current()) setResume(() => () => redirect(address))
        return
      }
    }
    await redirect(address)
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
  if (resume)
    return (
      <Stack gap="md">
        <p role="alert">
          Sign-in was approved, but encrypted access couldn’t be confirmed. Check Connected
          applications on an approved device within 24 hours.
        </p>
        {error && <FieldError message={error} />}
        <Button
          variant="filled"
          disabled={busy}
          onClick={() => void run(resume, { text: errorText })}
        >
          Continue to <Masked text={application.name} />
        </Button>
      </Stack>
    )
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
      <Stack gap="lg" place={trial ? undefined : 'min-h-0 overflow-y-auto overscroll-contain'}>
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
              change={next => {
                if (!next.scopes.includes('encrypted.read')) setSelectedChats([])
                change(next)
              }}
              isAdmin={me.is_site_admin}
            />
          )}
          {me && sendEncrypted && !encrypted && (
            <FieldError message="Allow reading encrypted chats before sending in them." />
          )}
          {me &&
            encrypted &&
            (request.e2ee_device ? (
              <EncryptedAccessPicker
                choices={choices}
                selected={selectedChats}
                change={setSelectedChats}
                send={sendEncrypted}
              />
            ) : (
              <FieldError message="The application did not provide its encryption device. Start sign-in again." />
            ))}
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
        {confirm && (
          <SignInLinks>
            {(links, list) => (
              <Stack
                gap="sm"
                ref={confirmation}
                tabIndex={-1}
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
        )}
      </Stack>
      {!confirm && (
        <Surface
          radius="none"
          pad="sm"
          gap="none"
          safe="bottom"
          tone="plain"
          look="bg-surface"
          place="shrink-0"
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
                disabled={!visible || busy || blocked || encryptedBlocked}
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
      <Surface
        tone="plain"
        radius="lg"
        pad="lg"
        gap="md"
        place="w-full max-w-lg self-center min-h-0 max-h-full"
      >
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
