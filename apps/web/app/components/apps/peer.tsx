'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useAccount, useStore } from '../../lib/client/react'
import type { P2pApp } from '../../lib/p2p/app/runtime'
import type { Servers, ServerView } from '../../lib/p2p/server'
import type { Workspace } from '../../lib/p2p/workspace'
import { MAX_OPS, MAX_RECORDS, type Template } from '../../lib/p2p/workspace/model'
import { useMask } from '../../lib/store'
import { Button, Select } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAction, useRefreshOn, useRefreshWhen, useSource } from '../loaded'
import { FieldError, Note } from '../ui'
import { PeerRecords, type PeerControls } from './peer_records'
import { FieldGrid } from './view_layout'

const options: Record<Template, string> = { board: 'Board', poll: 'Poll' }
type Manage = { op: 'install'; template: Template; ch: string } | { op: 'remove'; app: string }

export function PeerApps({ page, ...props }: PeerControls & { page: Workspace }) {
  const mask = useMask()
  const [selected, select] = useState('')
  const [channel, setChannel] = useState('')
  const [pending, review] = useState<Manage>()
  const active = page.apps.find(a => a.id === selected) ?? page.apps[0]
  const chosen = page.channels.find(c => c.id === channel) ?? page.channels[0]
  const installed = [...page.apps, ...page.unavailable]
  const available = (['board', 'poll'] as const).filter(t => !installed.some(a => a.template === t))
  const channelName = (ch: string) => mask(page.channels.find(c => c.id === ch)?.name ?? '')
  const { busy, write } = props
  if (pending && page.manage) {
    const target =
      pending.op === 'install'
        ? available.includes(pending.template) &&
          page.channels.some(c => c.id === pending.ch) &&
          pending
        : installed.find(a => a.id === pending.app)
    return (
      <Surface pad="md" gap="md" border tone="high" look="wrap-anywhere">
        {target ? (
          <>
            <strong>
              {pending.op === 'install' ? 'Install' : 'Remove'} {options[target.template]}
              {'ch' in target && typeof target.ch === 'string'
                ? ' in #' + channelName(target.ch)
                : ' from this room'}
              ?
            </strong>
            <p>
              {pending.op === 'install'
                ? 'Everyone in the room can see these records and their authors. Members can keep copies on their devices.'
                : 'Everyone loses this app from the workspace. Copies of earlier events may remain on devices. Reinstalling starts with an empty app.'}
            </p>
          </>
        ) : (
          <p>This workspace has changed. Choose the app again.</p>
        )}
        <Row gap="sm" wrap>
          {target && (
            <Button
              size="md"
              variant={pending.op === 'install' ? 'filled' : 'filled-danger'}
              busy={busy}
              onClick={() =>
                write(pending, () => {
                  review(undefined)
                  select('')
                })
              }
            >
              {pending.op === 'install' ? 'Confirm installation' : 'Confirm removal'}
            </Button>
          )}
          <Button size="md" onClick={() => review(undefined)} disabled={busy}>
            Cancel
          </Button>
        </Row>
      </Surface>
    )
  }

  return (
    <Stack gap="sm" look="wrap-anywhere">
      {page.full && (
        <p role="status" className="text-sm font-medium">
          This room has reached the workspace event limit. Only complete collections can be shown,
          in read-only mode.
        </p>
      )}
      {page.manage &&
        page.unavailable.map(app => (
          <Row gap="sm" wrap key={app.id}>
            <span>{options[app.template]} is installed but unavailable.</span>
            <Button
              size="md"
              variant="danger"
              disabled={busy}
              onClick={() => review({ op: 'remove', app: app.id })}
            >
              Remove {options[app.template]}
            </Button>
          </Row>
        ))}
      {!page.channels.length && (
        <Note>
          Workspace apps need a public text channel with shared history, no slow mode and no
          disappearing messages.
        </Note>
      )}
      {page.manage && !!available.length && chosen && !page.full && (
        <FieldGrid>
          <Select
            label="Public channel"
            fill
            value={chosen.id}
            onChange={e => setChannel(e.target.value)}
          >
            {page.channels.map(c => (
              <option key={c.id} value={c.id}>
                #{mask(c.name)}
              </option>
            ))}
          </Select>
          <Row gap="xs" wrap>
            {available.map(template => (
              <Button
                key={template}
                size="md"
                disabled={busy}
                variant="tonal"
                onClick={() => review({ op: 'install', template, ch: chosen.id })}
              >
                Install {options[template]}
              </Button>
            ))}
          </Row>
        </FieldGrid>
      )}
      {active ? (
        <>
          <FieldGrid>
            <Select
              label="Public app"
              fill
              value={active.id}
              onChange={e => select(e.target.value)}
            >
              {page.apps.map(app => (
                <option key={app.id} value={app.id}>
                  {options[app.template]} · #{channelName(app.ch)}
                </option>
              ))}
            </Select>
            {page.manage && (
              <Button
                size="md"
                variant="danger"
                place="justify-self-start"
                disabled={busy}
                onClick={() => review({ op: 'remove', app: active.id })}
              >
                Remove app
              </Button>
            )}
          </FieldGrid>
          <PeerRecords key={active.id} {...props} app={active} />
        </>
      ) : (
        !page.unavailable.length && (
          <p>
            {page.manage
              ? 'No public apps here yet.'
              : 'No apps are available. A member with Manage server can install one.'}
          </p>
        )
      )}
    </Stack>
  )
}

function Connected({
  identity,
  servers,
  room,
  me,
  seq,
}: {
  identity: P2pApp
  servers: Servers
  room: string
  me: string
  seq: number
}) {
  const owner = identity.owner
  const alive = useRef(true)
  useLayoutEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])
  const current = (ch?: string) => {
    const s = identity.useP2p.getState()
    const viewer = owner.store.getState()
    return (
      alive.current &&
      identity.isCurrent() &&
      owner.mode === 'shown' &&
      !viewer.guest &&
      viewer.settings.workspace_apps === true &&
      !!viewer.settings.p2p &&
      identity.servers === servers &&
      servers.me === me &&
      s.me === me &&
      s.enabled &&
      !s.reader &&
      !s.elsewhere &&
      !s.paused &&
      s.servers[room]?.me === 'join' &&
      (ch === undefined || identity.peerVisible(s, room, ch))
    )
  }
  const [load, source] = useSource(
    async signal => {
      try {
        const page = await servers.workspace.list(room, ch => !signal.aborted && current(ch))
        return { page }
      } catch (e) {
        // A refused refresh replaces the old page, including any open draft.
        return { error: e instanceof Error ? e.message : 'Could not open the workspace.' }
      }
    },
    [identity, servers, room, me]
  )
  useRefreshWhen(source, seq)
  useRefreshOn(source, { front: true })
  const { run, busy, error, fail } = useAction()
  const write: PeerControls['write'] = (change, done) => {
    void run(
      async () => {
        await servers.workspace.write(room, change, current)
        if (!current()) return
        done()
        source.refresh()
      },
      { guard: identity.inIdentity }
    )
  }
  return (
    <Stack gap="md" as="section" aria-label="Peer workspace" place="min-w-0">
      <Row wrap gap="sm" justify="between">
        <strong>Public workspace</strong>
        <Button
          size="md"
          disabled={busy}
          onClick={() => {
            fail(null)
            source.refresh()
          }}
        >
          Refresh
        </Button>
      </Row>
      <Note>
        Board and Poll share signed records with room members. Copies can remain on their devices.
        Private apps, hidden fields, documents, files, grants and automation are unavailable here.
      </Note>
      <Note>
        Each app accepts up to {MAX_RECORDS} records. This room supports {MAX_OPS.toLocaleString()}{' '}
        stored workspace changes, including edits and deletions.
      </Note>
      <FieldError message={error} />
      <Loaded load={load} what="workspace apps">
        {result =>
          result.page ? (
            <PeerApps
              page={result.page}
              me={me}
              member={id => identity.memberName(room, id)}
              busy={busy}
              write={write}
            />
          ) : (
            <FieldError message={result.error ?? null} />
          )
        }
      </Loaded>
    </Stack>
  )
}

const accessible = (v: ServerView | undefined) =>
  v?.me === 'join' &&
  !v.readOnly &&
  !v.upgraded &&
  !v.awaitingAcl &&
  v.checkpoint?.kind !== 'verifying'

export function PeerWorkspace({ room }: { room: string }) {
  const owner = useAccount()
  const identity = useP2pApp()
  const [open, setOpen] = useState(false)
  const visible = owner.viewing.useViewing(s => s.revision)
  const enabled = useStore(s => !s.guest && s.settings.workspace_apps === true)
  const me = useP2p(s => s.me)
  const v = useP2p(s => s.servers[room])
  const running = useP2p(s => s.enabled && !s.elsewhere && !s.reader && !s.paused)
  if (!enabled || !identity || !identity.isCurrent() || !me || !accessible(v)) return null
  if (!running || !identity.servers)
    return <Note>Open the tab running this P2P identity to use its apps.</Note>
  const toggle = (
    <Button
      size="md"
      place="self-start"
      variant="tonal"
      aria-expanded={open}
      onClick={() => setOpen(!open)}
    >
      {open ? 'Close workspace apps' : 'Open workspace apps'}
    </Button>
  )
  // The entry also appears in the room overview. Do not scan content until
  // the member actually opens this workspace.
  if (!open) return toggle
  const gate = v.channels.map(c => [
    c.id,
    c.everyoneSees,
    c.send,
    c.sensitive,
    c.disappear_seconds,
    c.slow,
  ])
  return (
    <Stack gap="md" place="min-w-0">
      {toggle}
      <Connected
        key={JSON.stringify([
          owner.renderKey,
          identity.localId,
          me,
          room,
          visible,
          v.perms,
          v.history,
          v.timedOutUntil,
          gate,
        ])}
        identity={identity}
        me={me}
        room={room}
        servers={identity.servers}
        seq={v.seq}
      />
    </Stack>
  )
}
