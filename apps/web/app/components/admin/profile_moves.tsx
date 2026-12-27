'use client'

import { useState } from 'react'
import { ask, asked, ops, sendTo } from '../../lib/asks'
import { moveNames, type AccessProfile } from '../../lib/admin/access'
import type { ResultOf } from '../../lib/api/ops'
import { useAccount, useStore } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import { Button, CheckRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAccountSource, useAction } from '../loaded'
import { Name, NameArea } from '../name'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError } from '../ui'
import { ProfilePick } from './access_fields'
import { useAccountChanges } from './account_state'

type Job = ResultOf<typeof ops.admin_profile_job>
type Source = { from_profile: number } | { from_code: number } | { usernames: string[] }

function JobProgress({ job, refresh }: { job: Job; refresh: () => void }) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const paused = job.status === 'paused'
  const change = () =>
    void run(async () => {
      const args = { path: { id: job.id } }
      if (!current()) return
      if (paused) await sendTo(account, ask.call(ops.admin_profile_resume, args))
      else await sendTo(account, ask.call(ops.admin_profile_pause, args))
      if (current()) refresh()
    })
  return (
    <Stack gap="xs">
      <Row wrap gap="xs">
        <span className="min-w-0 flex-1 text-sm">
          #{job.id} · {job.status} · {job.done} of {job.total} processed · {job.skipped} skipped
        </span>
        {(paused || job.status === 'running') && (
          <Button busy={busy} onClick={change}>
            {paused ? 'Resume' : 'Pause'}
          </Button>
        )}
      </Row>
      {job.note && <p className="text-xs wrap-anywhere">{job.note}</p>}
      <FieldError message={error} />
    </Stack>
  )
}

function RecentJobs() {
  const [load, source] = useAccountSource(
    signal => ask.call(ops.admin_profile_jobs, { signal }),
    [],
    { everyMs: 10000, empty: jobs => jobs.length === 0 }
  )
  return (
    <Loaded load={load} what="profile changes" empty="No profile changes yet.">
      {jobs => (
        <Stack gap="sm">
          <Button place="self-start" onClick={() => source.refresh()}>
            Refresh
          </Button>
          {jobs.map(job => (
            <JobProgress key={job.id} job={job} refresh={() => source.refresh()} />
          ))}
        </Stack>
      )}
    </Loaded>
  )
}

export function ProfileJobs() {
  const [open, setOpen] = useState(false)
  return (
    <Surface gap="sm" pad="md" radius="lg">
      <Button place="self-start" aria-expanded={open} onClick={() => setOpen(!open)}>
        Recent profile changes
      </Button>
      {open && <RecentJobs />}
    </Surface>
  )
}

function TrackMove({ id }: { id: number }) {
  const [load, source] = useAccountSource(
    signal => ask.call(ops.admin_profile_job, { path: { id }, signal }),
    [id],
    { everyMs: 3000 }
  )
  return (
    <Loaded load={load} what="profile change">
      {job => <JobProgress job={job} refresh={() => source.refresh()} />}
    </Loaded>
  )
}

export function MoveAccounts({
  from,
  initial,
  close,
}: {
  from: Source
  initial?: AccessProfile
  close: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const [load] = useAccountSource(signal => ask.call(ops.admin_profiles, { signal }), [])
  const [target, setTarget] = useState<number | null>(
    initial?.is_default ? null : (initial?.id ?? null)
  )
  const [keep, setKeep] = useState(true)
  const [job, setJob] = useState<number | null>(null)
  const { busy, error, run } = useAction()
  const changed = useAccountChanges(s => s.changed)
  const dismiss = () => {
    if (busy) return
    if (job !== null) changed()
    close()
  }
  const move = (id: number) =>
    void run(async () => {
      if (!current()) return
      const result = await sendTo(
        account,
        ask.call(ops.admin_profile_move, { path: { id }, body: { ...from, keep_current: keep } })
      )
      if (current()) setJob(result.id)
    })
  return (
    <Dialog title="Move accounts" onClose={dismiss}>
      <Stack gap="md">
        {job !== null ? (
          <>
            <p className="text-sm">
              You can close this dialog and check progress in Access profiles.
            </p>
            <TrackMove id={job} />
          </>
        ) : (
          <Loaded load={load} what="access profiles">
            {profiles => {
              const id = target ?? profiles.find(p => p.is_default)?.id
              const same = 'from_profile' in from && id === from.from_profile
              return (
                <>
                  <p>
                    {'from_profile' in from
                      ? 'Move all accounts from this profile.'
                      : 'from_code' in from
                        ? 'Move all accounts registered with code #' + from.from_code + '.'
                        : 'Move ' + from.usernames.length + ' selected accounts.'}
                  </p>
                  <p className="text-sm text-on-surface-variant">
                    Site admins and accounts managed by the config file will be skipped.
                  </p>
                  <ProfilePick
                    profiles={profiles}
                    value={target}
                    change={setTarget}
                    disabled={busy}
                  />
                  {same && <p className="text-sm">Choose a different profile.</p>}
                  <CheckRow
                    label="Keep existing server memberships"
                    checked={keep}
                    onChange={setKeep}
                    disabled={busy}
                  />
                  {!keep && (
                    <p className="text-sm text-error">
                      Members may be removed from servers outside the new profile’s list. Servers
                      they created are kept.
                    </p>
                  )}
                  <FieldError message={error} />
                  <Button
                    variant="filled"
                    onClick={() => {
                      if (id != null) move(id)
                    }}
                    busy={busy}
                    disabled={id == null || same}
                  >
                    Move accounts
                  </Button>
                </>
              )
            }}
          </Loaded>
        )}
        <Button onClick={dismiss} disabled={busy}>
          {job === null ? 'Cancel' : 'Done'}
        </Button>
      </Stack>
    </Dialog>
  )
}

export function ProfileMembers({ profile }: { profile: AccessProfile }) {
  const [move, setMove] = useState<Source | null>(null)
  const [adding, setAdding] = useState(false)
  const [input, setInput] = useState('')
  const names = moveNames(input)
  const openAdmin = useStore(s => s.openAdmin)
  const [load, source] = useAccountPages(
    (cursor, signal) =>
      asked(
        ask.call(ops.admin_profile_members, {
          path: { id: profile.id },
          query: { cursor },
          signal,
        }),
        page => ({ items: page.items, next: page.next ?? null })
      ),
    row => row.uid,
    [profile.id]
  )
  return (
    <Stack gap="sm">
      <Row wrap gap="xs">
        <Button onClick={() => source.refresh()}>Refresh</Button>
        {!profile.archived && (
          <Button aria-expanded={adding} onClick={() => setAdding(!adding)}>
            Add accounts
          </Button>
        )}
        <Button onClick={() => setMove({ from_profile: profile.id })}>Move all accounts</Button>
      </Row>
      {adding && (
        <Stack gap="xs">
          <Stack as="label" text="sm" gap="xs">
            Usernames, one per line
            <NameArea
              rows={4}
              value={input}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              onChange={e => setInput(e.target.value)}
            />
          </Stack>
          <Row gap="sm" wrap>
            <span className="text-sm">{names.length} of 500 accounts</span>
            <Button
              variant="tonal"
              disabled={!names.length || names.length > 500}
              onClick={() => setMove({ usernames: names })}
            >
              Review move
            </Button>
          </Row>
        </Stack>
      )}
      <Loaded load={load} what="profile members" empty="No accounts have this profile.">
        {pages => (
          <>
            {pages.items.map(member => (
              <Row key={member.uid} gap="sm" wrap>
                <Name of={handleName(member.username)} look="min-w-0 flex-1 truncate" />
                <span className="text-sm">#{member.uid}</span>
                <Button onClick={() => openAdmin('users', member.username)}>View account</Button>
              </Row>
            ))}
            <More pages={pages} />
          </>
        )}
      </Loaded>
      {move && (
        <MoveAccounts
          from={move}
          initial={'usernames' in move ? profile : undefined}
          close={() => {
            setMove(null)
            source.refresh()
          }}
        />
      )}
    </Stack>
  )
}
