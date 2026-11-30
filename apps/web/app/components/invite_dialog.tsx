'use client'

import { useContext, useEffect, useState, type ReactNode } from 'react'
import { Eye } from 'lucide-react'
import { nameText, serverCalled } from '../lib/names'
import { featureAt, isUnsupported } from '../lib/place/feature'
import {
  invites as invitesFeature,
  OWN_ONLY_NOTE,
  type InviteRow,
  type Invites,
  type Made,
  type MakeOpts,
} from '../lib/place/invites'
import { reusableLink } from '../lib/invite_rules'
import { HostedServer, type Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { time } from '../lib/platform/time'
import { PAUSE_CHOICES } from '../lib/invite_rules'
import { untilText } from '../lib/notify'
import { useAccount } from '../lib/client/react'
import { useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name, NameInput, NameSelect } from './name'
import { CopyButton, QrCode } from './share_code'
import { SettingsSectionVisible } from './settings_section_visible'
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
          <p className="truncate text-sm font-medium">
            {row.label || 'Invite'}
            {row.guestsOnly ? ' · Guest link' : ''}
            {row.tail ? ` · …${row.tail}` : ''}
          </p>
          <p className="text-xs text-on-surface-variant">
            {row.state === 'revoked' ? 'Revoked' : expiryText(row.ends, now)}
            {row.max !== null
              ? ` · ${row.uses} of ${row.max} uses`
              : row.uses > 0
                ? ` · Used ${row.uses} ${row.uses === 1 ? 'time' : 'times'}`
                : ''}
          </p>
          {!row.mine && row.makerName && (
            <p className="truncate text-xs text-on-surface-variant">
              Made by <Name of={row.makerName} look="text-xs" />
            </p>
          )}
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

const listHeading = 'text-xs font-medium tracking-wide text-on-surface-variant uppercase'

function InviteRows({ invites }: { invites: Invites }) {
  const state = useLive(invites.state)
  const account = useAccount()
  const [maker, setMaker] = useState('')
  const onRevoke = (row: InviteRow) =>
    account.store.getState().askConfirm({
      title: 'Revoke Invite',
      body: `Revoke this invite? ${state.revokeLine}`,
      confirm: 'Revoke',
      action: () => void invites.revoke(row.id),
    })
  if (!state.ready) return <p className="text-sm text-on-surface-variant">Loading invites…</p>
  const now = time().now()
  const mine = state.rows.filter(r => r.mine)
  const others = state.rows.filter(r => !r.mine)
  const makers = [
    ...new Map(
      others.flatMap(r => (r.maker && r.makerName ? [[r.maker, r.makerName] as const] : []))
    ),
  ]
  const shown = maker ? others.filter(r => r.maker === maker) : others
  const picked = makers.find(([k]) => k === maker)?.[1]
  const lines = (rows: InviteRow[]) => (
    <Stack as="ul" gap="sm" data-invites>
      {rows.map(r => (
        <InviteLine key={r.id} row={r} now={now} onRevoke={() => onRevoke(r)} />
      ))}
    </Stack>
  )
  return (
    <Stack gap="lg">
      {(state.paused || state.canPause) && <PauseBlock invites={invites} />}
      <Stack gap="sm" data-own-invites>
        <p className={listHeading}>Your links</p>
        {state.ownOnly && <p className="text-xs text-on-surface-variant">{OWN_ONLY_NOTE}</p>}
        {mine.length === 0 ? (
          <p className="text-sm text-on-surface-variant">No invites yet.</p>
        ) : (
          lines(mine)
        )}
      </Stack>
      {state.manage && (
        <Stack gap="sm" data-everyone-invites>
          <p className={listHeading}>Everyone&apos;s links</p>
          {makers.length > 0 && (
            <Row gap="sm" align="end" wrap>
              <Stack as="label" gap="2xs">
                <span className="text-xs text-on-surface-variant">Made by</span>
                <NameSelect
                  value={maker}
                  onChange={e => setMaker(e.target.value)}
                  aria-label="Made by"
                  className={fieldCls}
                >
                  <option value="">Anyone</option>
                  {makers.map(([k, n]) => (
                    <option key={k} value={k}>
                      {nameText(n)}
                    </option>
                  ))}
                </NameSelect>
              </Stack>
              {picked && shown.some(r => r.revoke) && (
                <Button
                  variant="danger"
                  onClick={() =>
                    account.store.getState().askConfirm({
                      title: 'Revoke Their Invites',
                      body: `Revoke every invite of theirs? ${state.revokeLine}`,
                      bodyName: nameText(picked),
                      confirm: 'Revoke all',
                      action: () => void invites.revokeAll(maker),
                    })
                  }
                >
                  Revoke all from <Name of={picked} />
                </Button>
              )}
            </Row>
          )}
          {shown.length === 0 ? (
            <p className="text-sm text-on-surface-variant">No invites from anyone else.</p>
          ) : (
            lines(shown)
          )}
        </Stack>
      )}
    </Stack>
  )
}

export const pausedLine = (until: number | null, now: number) =>
  until === null
    ? 'Invites are paused until you resume them.'
    : `Invites are paused ${untilText(until, now)}.`

// Whether invites are paused, and for who may, pausing and resuming them.
function PauseBlock({ invites }: { invites: Invites }) {
  const state = useLive(invites.state)
  const [pick, setPick] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const now = time().now()
  const run = async (step: Promise<string | null>) => setError(await step)
  return (
    <Stack gap="sm" data-invite-pause={state.paused ? 'paused' : 'open'}>
      <p className={listHeading}>Pause invites</p>
      {state.paused ? (
        <p className="text-sm text-on-surface" role="status">
          {pausedLine(state.paused.until, now)}
        </p>
      ) : (
        <p className="text-xs text-on-surface-variant">
          Nobody new can join while invites are paused. Members stay.
        </p>
      )}
      {state.canPause && (
        <Row gap="sm" align="end" wrap>
          {state.paused ? (
            <Button onClick={() => void run(invites.resume())}>Resume invites</Button>
          ) : (
            <>
              <Stack as="label" gap="2xs">
                <span className="text-xs text-on-surface-variant">For</span>
                <select
                  value={pick}
                  onChange={e => setPick(Number(e.target.value))}
                  aria-label="Pause for"
                  className={fieldCls}
                >
                  {PAUSE_CHOICES.map((c, n) => (
                    <option key={c.label} value={n}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </Stack>
              <Button
                variant="danger"
                onClick={() => void run(invites.pause(PAUSE_CHOICES[pick]?.hours ?? null))}
              >
                Pause invites
              </Button>
            </>
          )}
        </Row>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

function WatchedRows({ invites }: { invites: Invites }) {
  const visible = useContext(SettingsSectionVisible)
  useEffect(() => (visible ? invites.watch() : undefined), [invites, visible])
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
  channel = null,
  children,
}: {
  place: Place
  name: ReactNode
  // The channel the invite lands in.
  channel?: string | null
  children?: ReactNode
}) {
  const here = featureAt(invitesFeature, place)
  if (isUnsupported(here)) return null
  return (
    <InviteForm invites={here} name={name} channel={channel}>
      {children}
    </InviteForm>
  )
}

function InviteForm({
  invites,
  name,
  channel,
  children,
}: {
  invites: Invites
  name: ReactNode
  channel: string | null
  children?: ReactNode
}) {
  const state = useLive(invites.state)
  useEffect(() => invites.watch(), [invites])
  const [life, setLife] = useState<number | null>(null)
  const [uses, setUses] = useState<number | null>(null)
  const [label, setLabel] = useState('')
  const [guestsOnly, setGuestsOnly] = useState(false)
  const [made, setMade] = useState<Made | null>(null)
  const [editing, setEditing] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [sent, setSent] = useState<Record<string, string | null>>({})
  const now = time().now()
  const lifeIndex = life ?? state.defaultLifetime
  const make = async (o: MakeOpts) => {
    setBusy(true)
    setError(null)
    const res = await invites.create(o)
    setBusy(false)
    if ('made' in res) setMade(res.made)
    else setError(res.error)
  }
  // Your own link for this landing, shown again; else one made with the defaults.
  const own = state.rows.filter(r => r.mine && r.made !== null)
  const reused = (() => {
    const id = reusableLink(
      own.map(r => ({
        id: Number.isFinite(Number(r.id)) ? Number(r.id) : own.indexOf(r) + 1,
        expires_at: r.ends === null ? null : Math.floor(r.ends / 1000),
        max_uses: r.max,
        uses: r.uses,
        channel: r.channel,
        guests_only: r.guestsOnly,
        live: r.state === 'live',
      })),
      channel,
      Math.floor(now / 1000)
    )
    return id === null
      ? undefined
      : own.find((r, n) => (Number.isFinite(Number(r.id)) ? Number(r.id) : n + 1) === id)
  })()
  const shown: Made | null = made ?? reused?.made ?? null
  const shownRow = made ? undefined : reused
  useEffect(() => {
    if (!state.ready || state.blocked || shown || busy || error) return
    const ms = state.lifetimes[state.defaultLifetime]?.ms ?? null
    void make({ ms, uses: null, channel })
    // Once per dialog: only while nothing is shown.
  }, [state.ready, state.blocked, shown === null])
  const targets = invites.targets()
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
            {state.paused && (
              <p className="text-sm text-on-surface-variant" role="status">
                Invites are paused. Links you make work after that.
              </p>
            )}
            {shown && <MadeBox made={shown} />}
            {shownRow && (
              <p className="text-xs text-on-surface-variant" data-invite-ends>
                {expiryText(shownRow.ends, now)}
                {shownRow.max !== null ? ` · ${shownRow.uses} of ${shownRow.max} uses` : ''}
              </p>
            )}
            {state.note && <p className="text-xs text-on-surface-variant">{state.note}</p>}
            <FieldError message={error} />
            <Row gap="sm" wrap>
              <Button size="md" onClick={() => setEditing(e => !e)} aria-expanded={editing}>
                Edit link
              </Button>
            </Row>
            {(editing || shown === null) && (
              <Stack gap="sm" data-invite-edit>
                <Row gap="sm" align="end" wrap>
                  <Stack as="label" gap="2xs">
                    <span className="text-xs text-on-surface-variant">Expire after</span>
                    <select
                      value={lifeIndex}
                      onChange={e => setLife(Number(e.target.value))}
                      aria-label="Expire after"
                      className={fieldCls}
                    >
                      {state.lifetimes.map((t, n) => (
                        <option key={t.label} value={n}>
                          {t.label}
                        </option>
                      ))}
                    </select>
                  </Stack>
                  <Stack as="label" gap="2xs">
                    <span className="text-xs text-on-surface-variant">Max uses</span>
                    <select
                      value={uses ?? ''}
                      onChange={e => setUses(e.target.value === '' ? null : Number(e.target.value))}
                      aria-label="Max uses"
                      className={fieldCls}
                    >
                      {state.uses.map(u => (
                        <option key={u ?? 'none'} value={u ?? ''}>
                          {u === null ? 'No limit' : `${u} ${u === 1 ? 'use' : 'uses'}`}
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
                </Row>
                {(state.guestVisits || state.side === 'p2p') && (
                  <Stack gap="2xs">
                    <Row as="label" gap="xs">
                      <input
                        type="checkbox"
                        checked={guestsOnly && !!state.guestVisits}
                        disabled={!state.guestVisits}
                        onChange={e => setGuestsOnly(e.target.checked)}
                      />
                      Visit as guest
                    </Row>
                    <p className="text-xs text-on-surface-variant">
                      {state.guestVisits ?? 'Guest visits need a hosted server.'}
                    </p>
                  </Stack>
                )}
                <Row gap="sm" wrap>
                  <Button
                    variant="filled"
                    size="md"
                    disabled={busy}
                    onClick={() =>
                      void make({
                        ms: state.lifetimes[lifeIndex]?.ms ?? null,
                        uses,
                        label,
                        channel,
                        guestsOnly: guestsOnly && !!state.guestVisits,
                      }).then(() => setEditing(false))
                    }
                  >
                    Make new link
                  </Button>
                </Row>
              </Stack>
            )}
            {shown && targets.length > 0 && (
              <Stack gap="2xs" data-invite-send>
                <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
                  Send to
                </p>
                {targets.slice(0, 50).map(t => (
                  <Row key={t.key} gap="sm" justify="between">
                    <Name of={t.name} look="truncate text-sm text-on-surface" />
                    {t.key in sent && sent[t.key] === null ? (
                      <span className="text-xs text-on-surface-variant">Sent</span>
                    ) : (
                      <Button
                        size="sm"
                        onClick={() =>
                          void invites
                            .send(t.key, shown)
                            .then(refused => setSent(m => ({ ...m, [t.key]: refused })))
                        }
                      >
                        Send
                      </Button>
                    )}
                  </Row>
                ))}
              </Stack>
            )}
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
        channel={dialog.channel === undefined ? null : String(dialog.channel)}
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
