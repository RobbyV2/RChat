'use client'
import { useLayoutEffect, useRef, useState } from 'react'
import { loginHref } from '../../login/account_login'
import { ask, ops, sendTo } from '../../lib/asks'
import { client } from '../../lib/client/client'
import { heldLinkSession, linkChoice } from '../../lib/client/instance_links'
import { useAccount } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import { checkedReturn } from '../../lib/identity/authorization'
import { ownInstance } from '../../lib/instances'
import { handleName } from '../../lib/names'
import { openInBrowser } from '../../lib/platform'
import { inShell } from '../../lib/platform/desktop'
import { errorText } from '../../lib/slices/ctx'
import { restoreTheme, restoreStreamer } from '../../lib/start'
import { Button, ButtonLink } from '../controls'
import { Stack, Surface } from '../layout'
import { Loaded, useAction, useRequest } from '../loaded'
import { Name } from '../name'
import { FieldError, Masked } from '../ui'

async function review(account: AccountSession, handle: string) {
  const origin = account.conn.origin
  if (!inShell() && origin !== ownInstance()?.origin)
    throw new Error('Open this request on its own site.')
  restoreTheme(account)
  restoreStreamer(account)
  await account.store.getState().bootstrap(false)
  const inspect = async (owner: AccountSession) => {
    const answer = await sendTo(owner, ask.call(ops.review_logout, { path: { handle } }))
    return {
      owner,
      answer,
      username: owner.store.getState().me?.username,
      mark: owner.lifetime.sessionMark(),
    }
  }
  const initial = await inspect(account)
  if (initial.answer.matches) return initial
  for (const username of linkChoice(account, origin).users) {
    if (username === initial.username) continue
    const owner = heldLinkSession(origin, username)
    if (!owner || owner.conn.origin !== origin) continue
    await owner.store.getState().bootstrap(false)
    if (owner.store.getState().me?.username !== username) continue
    const result = await inspect(owner)
    if (result.answer.matches) return result
  }
  return initial
}

type Review = Awaited<ReturnType<typeof review>>
function Confirmation({ request, handle }: { request: Review; handle: string }) {
  const { owner, answer, username, mark } = request
  const shown = client.shownVersion()
  const heading = useRef<HTMLHeadingElement>(null)
  const [done, finish] = useState(false)
  const { busy, error, run } = useAction()
  useLayoutEffect(() => heading.current?.focus(), [])
  const current = () =>
    !!heading.current &&
    client.shownVersion() === shown &&
    owner.lifetime.sessionMark() === mark &&
    owner.store.getState().me?.username === username
  const confirm = (also_site: boolean) =>
    void run(
      async () => {
        if (!current()) throw new Error('The account changed. Start sign-out again.')
        const { redirect_to } = await sendTo(
          owner,
          ask.call(ops.confirm_logout, { path: { handle }, body: { also_site } })
        )
        if (!current()) return
        if (also_site) owner.store.getState().expireSession()
        finish(true)
        if (redirect_to) {
          const url = new URL(redirect_to)
          const address = checkedReturn(redirect_to, url.hostname || url.protocol.slice(0, -1))
          if (inShell()) await openInBrowser(address)
          else window.location.replace(address)
        }
      },
      { text: errorText }
    )
  return (
    <Stack gap="md">
      <h1 className="text-xl font-semibold" tabIndex={-1} ref={heading}>
        {done ? (
          <>
            You’re signed out of <Masked text={answer.name} />.
          </>
        ) : (
          <>
            Sign out of <Masked text={answer.name} />?
          </>
        )}
      </h1>
      <FieldError message={error} />
      {!done &&
        (!username || (answer.hinted && !answer.matches) ? (
          <Stack gap="sm">
            <p>This browser does not have the requested sign-in.</p>
            <ButtonLink href={loginHref('/logout/' + handle + '/')}>Sign in</ButtonLink>
          </Stack>
        ) : (
          <Stack as="fieldset" gap="md" disabled={busy}>
            <p>
              Account · <Name of={handleName(username, true)} />
            </p>
            <p>Signing out of the application keeps you signed in to this site.</p>
            <Button variant="filled" onClick={() => confirm(false)}>
              Sign out of <Masked text={answer.name} />
            </Button>
            <Button onClick={() => confirm(true)}>Also sign out of this site</Button>
            <ButtonLink href="/">Cancel</ButtonLink>
          </Stack>
        ))}
    </Stack>
  )
}

export function LogoutPage({ handle }: { handle: string }) {
  const account = useAccount()
  const load = useRequest(() => review(account, handle), [account, handle])
  return (
    <Stack as="main" gap="none" place="h-app overflow-y-auto overscroll-contain" look="safe-x">
      <Surface tone="plain" radius="lg" pad="lg" gap="md" place="w-full max-w-lg self-center">
        <Loaded load={load} what="the sign-out request">
          {request => <Confirmation request={request} handle={handle} />}
        </Loaded>
      </Surface>
    </Stack>
  )
}
