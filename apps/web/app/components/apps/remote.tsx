'use client'

import { useCallback, useLayoutEffect, useRef, useState } from 'react'
import { useStore as useSnapshot } from 'zustand'
import { remoteSession, type RemoteSession } from '../../lib/apps/remote'
import {
  localHost,
  remoteScope,
  remoteTarget,
  remoteViewer,
  type RemoteTarget,
} from '../../lib/apps/remote_scope'
import { client } from '../../lib/client/client'
import { useAccount, useStore } from '../../lib/client/react'
import { handleName, instanceAddress } from '../../lib/names'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name, NameInput } from '../name'
import { FieldError, Masked, Note } from '../ui'
import { RemoteAction, RemoteSignals } from './remote_actions'
import { RemoteRecords } from './remote_records'
import { FieldGrid } from './view_layout'

export function RemoteJoin() {
  const account = useAccount()
  const viewer = useStore(remoteViewer)
  const host = useStore(() => localHost(account))
  if (!viewer || !host || account.mode !== 'shown') return null
  return (
    <Join
      key={JSON.stringify([account.renderKey, viewer, host])}
      member={viewer + '@' + host}
      host={host}
    />
  )
}

function Join({ member, host }: { member: string; host: string }) {
  const account = useAccount()
  const [expanded, expand] = useState(false)
  const [origin, address] = useState('')
  const [id, number] = useState('')
  const [review, confirm] = useState<{
    target: RemoteTarget
    scope: ReturnType<typeof remoteScope>
  }>()
  const [session, enter] = useState<RemoteSession>()
  const [error, fail] = useState<string | null>(null)
  const live = useRef<RemoteSession | null>(null)
  const leave = useCallback(() => {
    live.current?.close()
    live.current = null
    enter(undefined)
    confirm(undefined)
    fail(null)
  }, [])

  useLayoutEffect(() => {
    const stop = client.subscribe(() => {
      if (account.mode !== 'shown' || client.shown() !== account) leave()
    })
    const visibility = () => live.current?.visibility(!document.hidden)
    document.addEventListener('visibilitychange', visibility)
    return () => {
      document.removeEventListener('visibilitychange', visibility)
      stop()
      live.current?.close()
      live.current = null
    }
  }, [account, leave])

  useLayoutEffect(() => {
    if (!review) return
    return review.scope.watch(leave)
  }, [review, leave])

  const join = () => {
    if (
      !review ||
      live.current ||
      document.hidden ||
      account.mode !== 'shown' ||
      localHost(account) !== host
    )
      return
    if (!review.scope.allowed()) return leave()
    const next = remoteSession(account, review.target)
    live.current = next
    enter(next)
    void next.open()
  }

  if (session) return <Member remote={session} leave={leave} />
  return (
    <Stack gap="sm">
      <Button
        place="self-start"
        variant="tonal"
        aria-expanded={expanded}
        onClick={() => {
          leave()
          expand(!expanded)
        }}
      >
        {expanded ? 'Hide remote join' : 'Join an app on another instance'}
      </Button>
      {expanded &&
        (review ? (
          <Surface pad="md" gap="sm" border look="wrap-anywhere">
            <strong>
              Join app #{review.target.app} on{' '}
              <Name of={instanceAddress(review.target.origin.slice(8))} />
            </strong>
            <p>
              Your instance will share your address <Name of={handleName(member)} /> with this app’s
              instance. Both instances can read the app data you exchange. Closing this view stops
              renewal.
            </p>
            <Row gap="xs" wrap>
              <Button onClick={() => confirm(undefined)}>Back</Button>
              <Button variant="filled" onClick={join}>
                Join as <Name of={handleName(member)} />
              </Button>
            </Row>
          </Surface>
        ) : (
          <Surface
            as="form"
            pad="md"
            gap="sm"
            border
            autoComplete="off"
            onSubmit={event => {
              event.preventDefault()
              try {
                const target = remoteTarget(origin.trim(), id.trim(), host)
                if (target.origin === account.conn.origin)
                  throw new Error('Choose an app on another instance.')
                confirm({ target, scope: remoteScope(account) })
                fail(null)
              } catch (e) {
                fail(e instanceof Error ? e.message : 'Check the origin and number.')
              }
            }}
          >
            <Note>
              Enter the exact HTTPS origin and installation number supplied by the owner. Use your
              current account.
            </Note>
            <FieldGrid>
              <Stack as="label" gap="xs" text="sm">
                Instance origin
                <NameInput
                  type="url"
                  spellCheck={false}
                  autoCapitalize="none"
                  placeholder="https://chat.example"
                  value={origin}
                  onChange={e => address(e.currentTarget.value)}
                />
              </Stack>
              <TextField
                label="Installation number"
                inputMode="numeric"
                maxLength={16}
                value={id}
                onChange={e => number(e.currentTarget.value)}
              />
            </FieldGrid>
            <FieldError message={error} />
            <Button type="submit" place="self-start" disabled={!id.trim() || !origin.trim()}>
              Review join
            </Button>
          </Surface>
        ))}
    </Stack>
  )
}

function Member({ remote, leave }: { remote: RemoteSession; leave: () => void }) {
  const state = useSnapshot(remote.store)
  const { app, notice } = state
  const [changed, refresh] = useState(0)
  return (
    <Surface pad="md" gap="md" border look="wrap-anywhere">
      <Row wrap gap="sm">
        <h3 className="min-w-0 grow basis-40 font-medium">
          Remote app #{remote.id} on <Name of={instanceAddress(remote.origin.slice(8))} />
        </h3>
        <Button place="ml-auto" onClick={leave}>
          Close remote app
        </Button>
      </Row>
      {notice ? (
        <p role="alert">{notice}</p>
      ) : !app ? (
        <p role="status">Checking access…</p>
      ) : (
        <>
          <strong>
            <Masked text={app.name} />
          </strong>
          <Note>
            Granted roles · <Masked text={app.roles.join(', ') || 'None'} />
          </Note>
          <Note>
            Your instance renews this connection while the app is open and visible. Use names from
            the owner to open collections and actions. Hiding this page clears unsaved remote
            drafts.
          </Note>
          <RemoteRecords remote={remote} invalidated={state.invalidated + changed} />
          <RemoteAction
            remote={remote}
            key={state.invalidated}
            reload={() => refresh(value => value + 1)}
          />
          <RemoteSignals remote={remote} />
        </>
      )}
    </Surface>
  )
}
