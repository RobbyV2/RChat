'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import {
  appLinks,
  canConsent,
  linkViewer,
  readership,
  sourceCondition,
  type Decision,
  type Link,
} from '../../lib/apps/app_links'
import type { InstalledApp } from '../../lib/apps/installed'
import { useAccount, useStore } from '../../lib/client/react'
import { Button, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAction, useRefreshOn, useSource } from '../loaded'
import { FieldError, Masked } from '../ui'

type Props = { app: InstalledApp }
type Change = (send: (signal: AbortSignal) => Promise<unknown>) => void

function Routes({ title, routes, name }: { title: string; routes: Link['sends']; name: string }) {
  if (!routes.length) return null
  return (
    <Stack gap="xs">
      <strong>{title}</strong>
      {routes.map(route => (
        <Stack gap="xs" key={route.collection} look="wrap-anywhere">
          <p>
            <Masked text={route.collection} /> → <Masked text={route.into} /> ·{' '}
            <Masked text={route.fields.join(', ')} />
          </p>
          <p>
            {route.records == null
              ? 'Record count unavailable'
              : `${route.records} eligible at review`}
            .
            <Masked text={sourceCondition(route.see, name)} />
          </p>
          <code className="whitespace-pre-wrap">
            <Masked text={route.see} />
          </code>
          <p>
            <Masked text={readership(route.readers)} /> ·{' '}
            {route.members == null
              ? 'Reader count unavailable'
              : `${route.members} readers at review`}
          </p>
          <code className="whitespace-pre-wrap">
            <Masked text={route.readers} />
          </code>
        </Stack>
      ))}
    </Stack>
  )
}

function RemoteReview({
  link,
  busy,
  decide,
}: {
  link: Link
  busy: boolean
  decide: (decision: Decision) => void
}) {
  const done = link.state === 'remote_ended' || link.state === 'remote_paused'
  const available = !done && link.state !== 'remote_stale'
  return (
    <Stack gap="sm">
      <p>
        <Masked text={link.origin ?? ''} /> · Only approved fields can cross. The receiving instance
        must confirm each transfer.
      </p>
      {link.state === 'remote_stale' && (
        <p>
          This review is out of date or the peer is unavailable. End it before exchanging new
          offers.
        </p>
      )}
      {link.state === 'remote_offered' && (
        <p>
          Waiting for a matching offer. Both owners must send their offer. Retry after the other
          owner has set up theirs.
        </p>
      )}
      {link.state === 'remote_paired' && (
        <p>Both offers are in place. Send your current rules, field names and counts for review.</p>
      )}
      {link.state === 'remote_described' && (
        <p>Waiting for the other instance’s signed description.</p>
      )}
      {link.state === 'remote_incompatible' && (
        <p>The two descriptions have no matching field lists.</p>
      )}
      {link.state === 'remote_consented' && (
        <p>Both owners approved these descriptions. Each delivery needs a fresh permit.</p>
      )}
      {done && <p>This review has stopped. A new review requires fresh offers and approvals.</p>}
      <Row gap="sm" wrap>
        {available && (
          <Button size="md" disabled={busy} onClick={() => decide('offer')}>
            Resend offer
          </Button>
        )}
        {available && link.generation > 0 && (
          <Button size="md" disabled={busy} onClick={() => decide('describe')}>
            {link.state === 'remote_paired' ? 'Send signed description' : 'Resend description'}
          </Button>
        )}
        {available && link.approved && (
          <Button size="md" disabled={busy} onClick={() => decide('approve')}>
            Resend approval
          </Button>
        )}
        {done && (
          <Button size="md" disabled={busy} onClick={() => decide('end')}>
            Notify peer of end
          </Button>
        )}
      </Row>
    </Stack>
  )
}

function Review({
  link,
  owner,
  busy,
  decide,
}: {
  link: Link
  owner: boolean
  busy: boolean
  decide: (decision: Decision) => void
}) {
  const [ending, setEnding] = useState(false)
  return (
    <Surface pad="sm" gap="sm" border look="wrap-anywhere">
      <strong>
        <Masked text={link.name} /> · #{link.peer}
        {link.title && (
          <>
            {' '}
            · <Masked text={link.title} /> on <Masked text={link.server} />
          </>
        )}
      </strong>
      {link.state === 'active' && <p>Both owners approved this link.</p>}
      {!owner && link.origin && (
        <p>
          Approved link to <Masked text={link.origin} />
        </p>
      )}
      {owner && (
        <>
          {link.origin && <RemoteReview link={link} busy={busy} decide={decide} />}
          {link.state === 'offered' && (
            <p>
              Sending is off until the other installation makes a matching offer and both owners
              approve.
            </p>
          )}
          {link.state === 'incompatible' && (
            <p>Sending is off. These apps need matching fields and write events.</p>
          )}
          {link.state === 'unavailable' && (
            <p>Approval is unavailable until both counts can be verified.</p>
          )}
          {link.state === 'paused' && <p>Sharing is paused. Both owners need to approve again.</p>}
          {link.peer_revision > 0 &&
            (!link.origin || link.sends.length + link.receives.length > 0) && (
              <>
                <p>
                  Local revision {link.revision} · Other revision {link.peer_revision}
                </p>
                <Routes name={link.name} title="This app sends" routes={link.sends} />
                <Routes name={link.name} title="This app receives" routes={link.receives} />
                {link.origin ? (
                  <p>
                    Only fields that both the writer and the named link can see can cross. Who can
                    read it there is what the other app’s owner states, signed by their instance.
                    RChat here can’t check it. What has already crossed stays there under their
                    rules, whatever happens to this link.
                  </p>
                ) : (
                  <p>
                    RChat checks the other app’s current rules and sends only fields visible to both
                    the writer and the named link. The other app keeps records it has received under
                    its own rules, even after the link ends.
                  </p>
                )}
                {link.approved && !link.peer_approved && (
                  <p>Waiting for the other owner’s approval.</p>
                )}
                {link.peer_approved && !link.approved && (
                  <p>The other owner approved these revisions.</p>
                )}
              </>
            )}
          {link.state !== 'remote_ended' && link.state !== 'remote_paused' && (
            <Row gap="sm" wrap>
              {canConsent(link) && (
                <Button
                  size="md"
                  variant="filled"
                  disabled={busy}
                  onClick={() => decide('approve')}
                >
                  Approve these revisions
                </Button>
              )}
              {(link.approved || link.peer_approved) && (
                <Button size="md" disabled={busy} onClick={() => decide('pause')}>
                  Pause link
                </Button>
              )}
              {ending ? (
                <>
                  <Button
                    size="md"
                    variant="filled-danger"
                    disabled={busy}
                    onClick={() => decide('end')}
                  >
                    Confirm end
                  </Button>
                  <Button size="md" disabled={busy} onClick={() => setEnding(false)}>
                    Cancel
                  </Button>
                </>
              ) : (
                <Button size="md" variant="danger" disabled={busy} onClick={() => setEnding(true)}>
                  {link.state === 'offered' ? 'Withdraw offer' : 'End link'}
                </Button>
              )}
            </Row>
          )}
        </>
      )}
    </Surface>
  )
}

function Offer({
  name,
  busy,
  remote,
  send,
}: {
  name: string
  busy: boolean
  remote: boolean
  send: (peer: number, origin?: string) => void
}) {
  const [peer, setPeer] = useState('')
  const [away, setAway] = useState(false)
  const [origin, setOrigin] = useState('')
  return (
    <Stack
      gap="sm"
      as="form"
      onSubmit={event => {
        event.preventDefault()
        send(Number(peer), away ? origin.trim() : undefined)
      }}
    >
      <strong>
        <Masked text={name} />
      </strong>
      {remote && (
        <Select
          label="Location"
          value={away ? 'remote' : 'local'}
          onChange={e => setAway(e.target.value === 'remote')}
        >
          <option value="local">Local installation</option>
          <option value="remote">Another approved instance</option>
        </Select>
      )}
      {away && (
        <>
          <TextField
            label="Allowlisted HTTPS origin"
            placeholder="https://chat.example"
            value={origin}
            required
            onChange={e => setOrigin(e.target.value)}
          />
          <p>
            The signed offer shares the two installation numbers and link name. Both owners must
            review and approve before either app can send any record fields.
          </p>
        </>
      )}
      <TextField
        label="Other installation number"
        inputMode="numeric"
        pattern="[0-9]+"
        required
        value={peer}
        onChange={event => setPeer(event.target.value)}
      />
      <Button
        size="md"
        type="submit"
        place="self-start"
        disabled={busy || !peer || (away && (!remote || !origin))}
      >
        Offer to exchange descriptions
      </Button>
    </Stack>
  )
}

function Details({ app, record }: Props & { record?: string }) {
  const account = useAccount()
  const [client] = useState(() => appLinks(account, app))
  const [gone, setGone] = useState(false)
  const pending = useRef<AbortController | null>(null)
  useLayoutEffect(() => {
    const stop = () => setGone(true)
    client.session.addEventListener('abort', stop)
    return () => {
      pending.current?.abort()
      client.session.removeEventListener('abort', stop)
    }
  }, [client])
  const [load, source] = useSource(
    async signal => {
      try {
        return await client.read(signal, record)
      } catch (error) {
        // Never keep a previous owner's review visible beside a failed refresh.
        if (!signal.aborted) setGone(true)
        throw error
      }
    },
    [client, record],
    { everyMs: 30000 }
  )
  useRefreshOn(source, { front: true })
  const { busy, run, error } = useAction()
  const change: Change = send =>
    void run(async () => {
      const op = new AbortController()
      pending.current = op
      try {
        await send(op.signal)
      } finally {
        if (!op.signal.aborted && !client.session.aborted) source.retry()
      }
    })
  if (client.session.aborted) return null
  if (gone)
    return (
      <Button
        size="md"
        place="self-start"
        onClick={() => {
          source.retry()
          setGone(false)
        }}
      >
        Could not check app links. Retry
      </Button>
    )
  return (
    <Loaded load={load} what="app links" skeleton={null}>
      {data => {
        if (record != null)
          return data.shared_with.map(label => (
            <p key={label} className="text-sm wrap-anywhere">
              Shared with <Masked text={label} />
            </p>
          ))
        const available = app.definition.links?.filter(
          declaration =>
            !data.links.some(
              link =>
                link.name === declaration.name &&
                !['remote_paused', 'remote_ended'].includes(link.state)
            )
        )
        return (
          <Stack gap="sm">
            <p>
              Installation #{app.id} ·{' '}
              {data.remote ? 'Local and allowlisted remote links' : 'Remote delivery is off.'}
            </p>
            {data.links.map(link => (
              <Review
                key={JSON.stringify([
                  link.origin,
                  link.id,
                  link.generation,
                  link.revision,
                  link.peer_revision,
                ])}
                link={link}
                owner={data.owner}
                busy={busy}
                decide={decision => change(stop => client.decide(link, decision, stop))}
              />
            ))}
            {data.owner && !!available?.length && (
              <>
                <p>
                  Give the other owner this installation number. Matching offers share the app and
                  server names, rules, field names and counts for review. Transfers need approval
                  from both owners.
                </p>
                {available.map(({ name }) => (
                  <Offer
                    key={name}
                    name={name}
                    busy={busy}
                    remote={data.remote_review}
                    send={(peer, origin) => change(stop => client.offer(name, peer, stop, origin))}
                  />
                ))}
              </>
            )}
            {!data.links.length && !data.owner && <p>No active links.</p>}
            <FieldError message={error} />
            <Button size="md" place="self-start" disabled={busy} onClick={source.retry}>
              Refresh links
            </Button>
          </Stack>
        )
      }}
    </Loaded>
  )
}

function Guard({ app, record }: Props & { record?: string }) {
  const account = useAccount()
  const viewer = useStore(s => linkViewer(s, app, account.time.now()))
  if (!viewer) return null
  return (
    <Details
      key={JSON.stringify([
        account.renderKey,
        viewer,
        app.server,
        app.id,
        app.revision,
        app.can_manage,
        record,
      ])}
      app={app}
      record={record}
    />
  )
}

export function AppLinksPanel({ app }: Props) {
  const enabled = useStore(s => s.settings.app_links === true)
  const [open, setOpen] = useState(false)
  if (app.dm != null || app.state !== 'on' || (!app.definition.links?.length && !app.can_manage))
    return null
  if (!enabled)
    return app.definition.links?.length ? (
      <p>The site administrator has turned off app links.</p>
    ) : null
  return (
    <Stack gap="sm">
      <Button size="md" place="self-start" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? 'Hide app links' : 'App links'}
      </Button>
      {open && <Guard app={app} />}
    </Stack>
  )
}

export function AppSharedWith({ app, record }: Props & { record: string }) {
  return record ? <Guard app={app} record={record} /> : null
}
