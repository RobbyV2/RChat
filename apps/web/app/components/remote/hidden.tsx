'use client'

import { useState } from 'react'
import type { HeldRoom, RoomAction, RoomHide } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { instanceAddress, serverCalled } from '../../lib/names'
import { serverHost } from '../../lib/remote/servers'
import { errorText, useStore } from '../../lib/store'
import type { ReAuthBody } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, Select } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { SignInLinks } from '../sso/sign_in_methods'
import { FieldError, Note, fieldCls } from '../ui'

export function RoomHides() {
  const account = useAccount()
  const allowed = useStore(
    s =>
      !!s.me?.is_site_admin &&
      !s.guest &&
      !s.signedOut &&
      !s.authExpired &&
      s.settings.fed_servers_hold !== undefined
  )
  const [open, setOpen] = useState(false)
  if (!allowed) return null
  return (
    <Stack gap="sm">
      <Row gap="sm" wrap justify="between">
        <h3 className="font-medium">Shared servers held here</h3>
        <Button aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? 'Close copies' : 'Manage local copies'}
        </Button>
      </Row>
      {open && <Copies key={account.id} />}
    </Stack>
  )
}

function Copies() {
  const [selected, setSelected] = useState<HeldRoom | null>(null)
  const [load, source] = useAccountPages<HeldRoom>(
    (cursor, signal) => ask.call(ops.admin_fed_rooms, { query: { cursor }, signal }),
    row => row.room,
    []
  )
  if (selected)
    return (
      <Rules
        copy={selected}
        close={() => {
          setSelected(null)
          source.refresh()
        }}
      />
    )
  return (
    <Loaded load={load} what="shared server copies" empty="No shared copies are held here.">
      {pages => (
        <Stack gap="sm">
          {pages.items.map(copy => (
            <Surface row key={copy.room} gap="sm" pad="sm" radius="lg">
              <Stack gap="2xs" place="min-w-0 flex-1">
                <Name of={serverCalled(copy.original)} look="wrap-anywhere" />
                <Name of={instanceAddress(copy.home)} look="wrap-anywhere" />
                <Note>
                  {copy.state} · {copy.hidden} hidden
                </Note>
              </Stack>
              <Button variant="tonal" onClick={() => setSelected(copy)}>
                Manage
              </Button>
            </Surface>
          ))}
          <More pages={pages} />
        </Stack>
      )}
    </Loaded>
  )
}

const hint = (kind: string) =>
  kind === 'event'
    ? 'Local message ID or signed event ID'
    : kind === 'file'
      ? 'Local message ID, media ID or file SHA-256'
      : 'Member instance, including any port'

export function localTarget(kind: string, raw: string) {
  const value = raw.trim()
  if (kind === 'host') return serverHost(value)
  if (kind !== 'event' && kind !== 'file') return null
  if (!value || value.length > 300 || /\s/u.test(value)) return null
  if (kind === 'event' && !/^(?:[1-9][0-9]{0,18}|[A-Za-z0-9_-]{43})$/.test(value)) return null
  return value
}

function Rules({ copy, close }: { copy: HeldRoom; close: () => void }) {
  const account = useAccount()
  const [kind, setKind] = useState('event')
  const [target, setTarget] = useState('')
  const [reason, setReason] = useState('')
  const [stopping, setStopping] = useState(false)
  const [notice, setNotice] = useState('')
  const { run, busy, error, fail } = useAction()
  const room = copy.room
  const [load, source] = useAccountPages<RoomHide>(
    (cursor, signal) =>
      ask.call(ops.admin_fed_room_hides, { path: { room }, query: { cursor }, signal }),
    entry => JSON.stringify([entry.kind, entry.target]),
    [room],
    { showEmpty: false }
  )
  const signal = account.lifetime.sessionMark()
  const change = (body: RoomAction) =>
    sendTo(account, ask.call(ops.admin_fed_room_action, { path: { room }, body, signal }))
  const save = (entry?: RoomHide) => {
    const value = entry?.target ?? localTarget(kind, target)
    if (!value) return fail('Check the target for this rule.')
    setNotice('')
    void run(
      async () => {
        const result = await change(
          entry
            ? { action: 'unhide', kind: entry.kind, target: value }
            : { action: 'hide', kind, target: value, reason: reason.trim() || undefined }
        )
        if (signal.aborted) return
        setNotice(
          !result.changed
            ? 'This rule was already up to date.'
            : entry
              ? 'Restored here.'
              : 'Hidden here.'
        )
        if (!entry) {
          setTarget('')
          setReason('')
        }
        source.refresh()
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }
  const stop = async (reauth: ReAuthBody) => {
    await change({ action: 'stop', reauth })
    if (!signal.aborted) close()
  }
  return (
    <Stack gap="sm">
      <Row gap="sm" wrap>
        <Button onClick={close} disabled={busy}>
          All copies
        </Button>
        <Name of={serverCalled(copy.original)} look="font-medium wrap-anywhere" />
        <Name of={instanceAddress(copy.home)} look="wrap-anywhere" />
      </Row>
      <Note>
        These rules apply only to readers here. The signed history and other copies stay intact.
        Site administrators can review and undo these rules.
      </Note>
      <form
        onSubmit={e => {
          e.preventDefault()
          save()
        }}
      >
        <Stack gap="sm">
          <Select
            label="Hide here"
            disabled={busy}
            value={kind}
            onChange={e => {
              setKind(e.target.value)
              setTarget('')
            }}
          >
            <option value="event">A message and its thread</option>
            <option value="file">A file</option>
            <option value="host">Members from an instance and their messages</option>
          </Select>
          <NameInput
            className={fieldCls}
            disabled={busy}
            value={target}
            autoComplete="off"
            spellCheck={false}
            autoCapitalize="none"
            aria-label={hint(kind)}
            placeholder={hint(kind)}
            onChange={e => setTarget(e.target.value)}
          />
          <NameInput
            className={fieldCls}
            disabled={busy}
            value={reason}
            autoComplete="off"
            maxLength={500}
            aria-label="Private reason"
            placeholder="Private reason (optional)"
            onChange={e => setReason(e.target.value)}
          />
          <Button type="submit" place="self-start" disabled={busy || !target.trim()}>
            Hide here
          </Button>
        </Stack>
      </form>
      {notice && <p role="status">{notice}</p>}
      <FieldError message={error} />
      <Loaded load={load} what="local hide rules">
        {pages => (
          <Stack gap="sm">
            {!pages.items.length && <Note>Nothing is hidden here.</Note>}
            {pages.items.map(entry => (
              <Surface
                row
                key={JSON.stringify([entry.kind, entry.target])}
                pad="sm"
                gap="sm"
                radius="lg"
              >
                <Stack gap="2xs" place="min-w-0 flex-1">
                  <Note>
                    {entry.kind === 'host'
                      ? 'Member instance'
                      : entry.kind === 'event'
                        ? 'Message'
                        : 'Attachment'}
                  </Note>
                  {entry.kind === 'host' ? (
                    <Name of={instanceAddress(entry.target)} look="wrap-anywhere" />
                  ) : (
                    <Covered what="value" as="code" look="break-all">
                      {entry.target}
                    </Covered>
                  )}
                  {entry.reason && (
                    <Covered what="value" as="p" look="wrap-anywhere">
                      {entry.reason}
                    </Covered>
                  )}
                </Stack>
                <Button variant="tonal" disabled={busy} onClick={() => save(entry)}>
                  Unhide
                </Button>
              </Surface>
            ))}
            <More pages={pages} />
          </Stack>
        )}
      </Loaded>
      {['joining', 'live'].includes(copy.state) &&
        (stopping ? (
          <Surface pad="md" gap="sm" radius="lg">
            <p>
              Stop holding this server? Syncing will stop and the home instance will receive a
              notice. Existing history may remain here. Other holders keep their copies.
            </p>
            <SignInLinks>
              {(links, list) => (
                <>
                  {list.notice}
                  <ReAuthPrompt
                    purpose="fed_room_stop"
                    context={room}
                    links={links ?? []}
                    onBody={stop}
                  />
                </>
              )}
            </SignInLinks>
            <Button place="self-end" onClick={() => setStopping(false)}>
              Cancel
            </Button>
          </Surface>
        ) : (
          <Button
            variant="danger"
            place="self-start"
            disabled={busy}
            onClick={() => setStopping(true)}
          >
            Stop holding this server
          </Button>
        ))}
    </Stack>
  )
}
