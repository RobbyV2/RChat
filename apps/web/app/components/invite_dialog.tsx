'use client'

import { useEffect, useState, type ReactNode } from 'react'
import { Eye } from 'lucide-react'
import { serverCalled } from '../lib/names'
import { featureAt, isUnsupported } from '../lib/place/feature'
import {
  invites as invitesFeature,
  OWN_ONLY_NOTE,
  type InviteRow,
  type Invites,
  type Made,
} from '../lib/place/invites'
import { HostedServer, type Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { time } from '../lib/platform/time'
import { useAccount } from '../lib/client/react'
import { useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name, NameInput } from './name'
import { CopyButton, QrCode } from './share_code'
import { Dialog, FieldError, fieldCls } from './ui'

const areaCls = `${fieldCls} w-full resize-none font-mono text-xs break-all md:text-xs`

const expiryText = (ends: number | null, now: number) => {
  if (ends === null) return 'Never expires'
  if (ends <= now) return 'Expired'
  const h = Math.round((ends - now) / 3_600_000)
  if (h < 1) return 'Expires within an hour'
  if (h < 48) return `Expires in ${h} ${h === 1 ? 'hour' : 'hours'}`
  return `Expires in ${Math.round(h / 24)} days`
}

// A P2P code as a QR and a string; in streamer mode both stay hidden until asked for.
export function CodeBox({ text }: { text: string }) {
  const streamer = useStore(s => s.streamer)
  const [shown, setShown] = useState(false)
  if (streamer && !shown)
    return (
      <Button onClick={() => setShown(true)}>
        <Eye size={16} />
        Show code
      </Button>
    )
  return (
    <Stack gap="md" align="start">
      <div className="w-64 max-w-full">
        <QrCode text={text} label="P2P server invite code" size="lg" />
      </div>
      <Row gap="2xs" align="start" place="w-full">
        <textarea
          readOnly
          value={text}
          rows={4}
          aria-label="Invite code"
          data-p2p-code
          onFocus={e => e.currentTarget.select()}
          className={areaCls}
        />
        <CopyButton text={text} label="Copy invite code" />
      </Row>
      <p className="text-xs text-on-surface-variant">
        Anyone with this code can join while it is valid. Share it privately, not in an instance
        channel or DM: the instance would see it. A revoked code may still work until every member
        who can let people in has synced.
      </p>
    </Stack>
  )
}

// A new link of a hosted server, with a button that copies it.
function LinkBox({ url }: { url: string }) {
  return (
    <Stack gap="xs">
      <Row gap="2xs">
        <NameInput
          readOnly
          value={url}
          aria-label="Invite link"
          data-invite-link
          onFocus={e => e.currentTarget.select()}
          className={`${fieldCls} w-full font-mono text-xs`}
        />
        <CopyButton text={url} label="Copy invite link" />
      </Row>
      <p className="text-xs text-on-surface-variant">
        Copy it now: after a reload it is not shown again.
      </p>
    </Stack>
  )
}

const MadeBox = ({ made }: { made: Made }) =>
  made.kind === 'code' ? <CodeBox text={made.text} /> : <LinkBox url={made.url} />

function InviteLine({ row, now, onRevoke }: { row: InviteRow; now: number; onRevoke: () => void }) {
  const [open, setOpen] = useState(false)
  const shown = row.state === 'live' ? row.made : null
  return (
    <Surface
      as="li"
      data-invite-row={row.label || row.id.slice(0, 6)}
      pad="md"
      gap="sm"
      tone="base"
      radius="lg"
    >
      <Row gap="sm">
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-medium">{row.label || 'Invite'}</p>
          <p className="text-xs text-on-surface-variant">
            {row.state === 'revoked' ? 'Revoked' : expiryText(row.ends, now)}
            {row.mine ? ' · made by you' : ''}
          </p>
        </div>
        {shown && <Button onClick={() => setOpen(o => !o)}>{open ? 'Hide' : 'Show'}</Button>}
        {row.revoke && (
          <Button variant="danger" onClick={onRevoke}>
            Revoke
          </Button>
        )}
      </Row>
      {row.note && <p className="text-xs text-on-surface-variant">{row.note}</p>}
      {open && shown && <MadeBox made={shown} />}
    </Surface>
  )
}

function InviteRows({ invites }: { invites: Invites }) {
  const state = useLive(invites.state)
  const account = useAccount()
  const onRevoke = (row: InviteRow) =>
    account.store.getState().askConfirm({
      title: 'Revoke Invite',
      body: `Revoke this invite? ${state.revokeLine}`,
      confirm: 'Revoke',
      action: () => void invites.revoke(row.id),
    })
  if (!state.ready) return <p className="text-sm text-on-surface-variant">Loading invites…</p>
  const now = time().now()
  return (
    <Stack gap="sm">
      {state.ownOnly && <p className="text-xs text-on-surface-variant">{OWN_ONLY_NOTE}</p>}
      {state.rows.length === 0 ? (
        <p className="text-sm text-on-surface-variant">No invites yet.</p>
      ) : (
        <Stack as="ul" gap="sm" data-invites>
          {state.rows.map(r => (
            <InviteLine key={r.id} row={r} now={now} onRevoke={() => onRevoke(r)} />
          ))}
        </Stack>
      )}
    </Stack>
  )
}

function WatchedRows({ invites }: { invites: Invites }) {
  useEffect(() => invites.watch(), [invites])
  return <InviteRows invites={invites} />
}

// The invites of a place, with revoke where the reader may.
export function InviteList({ place }: { place: Place }) {
  const here = featureAt(invitesFeature, place)
  if (isUnsupported(here)) return null
  return <WatchedRows invites={here} />
}

// Making an invite of a place: how long it works and a label, then what to share. `children`
// sits between the form and the list.
export function InviteSection({
  place,
  name,
  children,
}: {
  place: Place
  name: ReactNode
  children?: ReactNode
}) {
  const here = featureAt(invitesFeature, place)
  if (isUnsupported(here)) return null
  return (
    <InviteForm invites={here} name={name}>
      {children}
    </InviteForm>
  )
}

function InviteForm({
  invites,
  name,
  children,
}: {
  invites: Invites
  name: ReactNode
  children?: ReactNode
}) {
  const state = useLive(invites.state)
  useEffect(() => invites.watch(), [invites])
  const [ttl, setTtl] = useState<number | null>(null)
  const [label, setLabel] = useState('')
  const [made, setMade] = useState<Made | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const lifetime = ttl ?? state.lifetimes[1]?.ms ?? state.lifetimes[0]?.ms ?? 0
  const make = async () => {
    setBusy(true)
    setError(null)
    const res = await invites.create(lifetime, label)
    setBusy(false)
    if ('made' in res) setMade(res.made)
    else setError(res.error)
  }
  return (
    <Stack gap="xl">
      <Stack as="section" gap="md">
        <p className="text-sm text-on-surface-variant">
          To {name}. {state.line}
        </p>
        {state.blocked ? (
          <p className="text-sm text-on-surface-variant" data-invite-blocked>
            {state.blocked}
          </p>
        ) : (
          <>
            <Row gap="sm" align="end" wrap>
              <Stack as="label" gap="2xs">
                <span className="text-xs text-on-surface-variant">Expires after</span>
                <select
                  value={lifetime}
                  onChange={e => setTtl(Number(e.target.value))}
                  aria-label="Expires after"
                  className={fieldCls}
                >
                  {state.lifetimes.map(t => (
                    <option key={t.ms} value={t.ms}>
                      {t.label}
                    </option>
                  ))}
                </select>
              </Stack>
              <Stack as="label" gap="2xs" place="flex-1">
                <span className="text-xs text-on-surface-variant">
                  Label (only for you and the server)
                </span>
                <input
                  value={label}
                  maxLength={state.labelMax}
                  onChange={e => setLabel(e.target.value)}
                  placeholder="For the book club"
                  className={fieldCls}
                />
              </Stack>
              <Button variant="filled" size="md" onClick={() => void make()} disabled={busy}>
                Create invite
              </Button>
            </Row>
            {state.note && <p className="text-xs text-on-surface-variant">{state.note}</p>}
            <FieldError message={error} />
            {made && <MadeBox made={made} />}
          </>
        )}
      </Stack>
      {children}
      <Stack as="section" gap="sm">
        <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
          Invites
        </p>
        <InviteRows invites={invites} />
      </Stack>
    </Stack>
  )
}

// The hosted invite dialog, opened by `server_create_invite`.
export function HostedInviteDialog() {
  const account = useAccount()
  const dialog = useStore(s => s.activeDialog)
  const detail = useStore(s =>
    dialog?.kind === 'server_invite' ? s.servers[dialog.server] : undefined
  )
  const close = useStore(s => s.closeDialog)
  if (dialog?.kind !== 'server_invite') return null
  return (
    <Dialog title="Invite people" onClose={close} full>
      <InviteSection
        key={dialog.server}
        place={HostedServer.open(account, dialog.server)}
        name={
          <Name
            of={serverCalled(detail?.display_name ?? dialog.server)}
            look="font-medium text-on-surface"
          />
        }
      />
    </Dialog>
  )
}
