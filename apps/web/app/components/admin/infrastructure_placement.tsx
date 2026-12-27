'use client'

import { useState } from 'react'
import { Plus } from 'lucide-react'
import { ask, asked, ops } from '../../lib/asks'
import {
  groupKeyError,
  placementChanges,
  placementTags,
  realtimeState,
  type PlacementGroup,
  type PlacementGroups,
} from '../../lib/admin/infrastructure_placement'
import { useStore } from '../../lib/client/react'
import { serverCalled } from '../../lib/names'
import { Button, Select } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useRefreshWhen } from '../loaded'
import { Name, NameArea, NameInput, NameSelect } from '../name'
import { Dialog, DialogActions, FieldError } from '../ui'
import { ServerSearch } from './accounts'
import { OperatorPanel, useOperatorAction } from './infrastructure'

function DestinationSelect({
  label,
  value,
  choices = [],
  change,
}: {
  label: 'Store for new uploads' | 'Engine for new apps'
  value: string
  choices?: string[]
  change: (key: string) => void
}) {
  if (!value && !choices.length) return null
  return (
    <Stack as="label" gap="xs" text="sm">
      {label}
      <NameSelect value={value} onChange={e => change(e.target.value)}>
        <option value="">Site default</option>
        {value && !choices.includes(value) && (
          <option value={value} disabled>
            Current choice unavailable
          </option>
        )}
        {choices.map(item => (
          <option key={item} value={item}>
            {item}
          </option>
        ))}
      </NameSelect>
    </Stack>
  )
}

function GroupForm({
  data,
  group,
  close,
  saved,
}: {
  data: PlacementGroups
  group?: PlacementGroup
  close: () => void
  saved: (key: string) => void
}) {
  const [key, setKey] = useState(group?.key ?? '')
  const [name, setName] = useState(group?.name ?? '')
  const [note, setNote] = useState(group?.note ?? '')
  const [required, setRequired] = useState(group?.require?.join(', ') ?? '')
  const [preferred, setPreferred] = useState(group?.prefer?.join(', ') ?? '')
  const [store, setStore] = useState(group?.store ?? '')
  const [engine, setEngine] = useState(group?.apps_db ?? '')
  const [own, setOwn] = useState(group?.realtime === 'own')
  const { busy, error, submit } = useOperatorAction()
  const require = placementTags(required)
  const prefer = placementTags(preferred)
  const keyError = group ? null : groupKeyError(key, data.groups)
  const cap = data.groups.filter(g => g.realtime === 'own' && g.key !== group?.key).length
  const full = cap >= data.own_limit && group?.realtime !== 'own'
  const body = {
    name: name.trim(),
    store: store || null,
    apps_db: engine || null,
    note,
    require: require ?? [],
    prefer: prefer ?? [],
    realtime: own ? ('own' as const) : ('shared' as const),
  }
  const patch = group && placementChanges(group, body)
  const invalid =
    !!keyError ||
    !name.trim() ||
    !require ||
    !prefer ||
    (full && own) ||
    (!!patch && !Object.keys(patch).length)
  const dismiss = () => {
    if (!busy) close()
  }
  function save() {
    if (invalid) return
    submit(
      group && patch
        ? ask.call(ops.patch_placement_group, {
            path: { key },
            body: patch,
          })
        : ask.call(ops.create_placement_group, {
            body: { ...body, key },
          }),
      result => saved(result.key)
    )
  }
  return (
    <Dialog full title={group ? 'Edit group' : 'New placement group'} onClose={dismiss}>
      <Stack
        as="form"
        gap="md"
        onSubmit={e => {
          e.preventDefault()
          save()
        }}
      >
        <Stack as="fieldset" gap="sm" disabled={busy} place="min-w-0">
          <Stack as="label" gap="xs" text="sm">
            Group key
            <NameInput
              required
              autoCapitalize="none"
              spellCheck={false}
              readOnly={!!group}
              maxLength={32}
              value={key}
              onChange={e => setKey(e.target.value)}
            />
          </Stack>
          <p className="text-xs text-on-surface-variant">
            Use a stable key without private information. This key cannot be changed later.
          </p>
          <FieldError message={key ? keyError : null} />
          <Stack as="label" gap="xs" text="sm">
            Group name
            <NameInput
              required
              value={name}
              onChange={e => setName(e.target.value)}
              maxLength={64}
            />
          </Stack>
          <Select
            label="Realtime"
            value={own ? 'own' : 'shared'}
            onChange={e => setOwn(e.target.value === 'own')}
          >
            <option value="shared">Shared</option>
            <option value="own" disabled={full}>
              Own realtime stream
            </option>
          </Select>
          {full && <p className="text-sm">All {data.own_limit} separate streams are allocated.</p>}
          <p className="text-sm text-on-surface-variant">
            Clients can open a separate connection for this group. The main connection carries its
            events until the group connection is ready.
          </p>
          <p className="text-sm text-on-surface-variant">
            Enter up to eight tags per field, such as pool=big, region=eu. If no copy qualifies,
            work can fall back to shared copies.
          </p>
          <Stack as="label" gap="xs" text="sm">
            Required tags
            <NameInput value={required} onChange={e => setRequired(e.target.value)} />
          </Stack>
          <Stack as="label" gap="xs" text="sm">
            Preferred tags
            <NameInput value={preferred} onChange={e => setPreferred(e.target.value)} />
          </Stack>
          {(!require || !prefer) && (
            <FieldError message="Use up to eight different keys per field in key=value form." />
          )}
          <DestinationSelect
            label="Store for new uploads"
            value={store}
            choices={data.stores}
            change={setStore}
          />
          <DestinationSelect
            label="Engine for new apps"
            value={engine}
            choices={data.app_labels}
            change={setEngine}
          />
          <p className="text-sm text-on-surface-variant">
            Existing files and installed apps keep their current locations. Only destinations
            available on every copy appear here.
          </p>
          <Stack as="label" gap="xs" text="sm">
            Admin note
            <NameArea value={note} onChange={e => setNote(e.target.value)} />
          </Stack>
        </Stack>
        <FieldError message={error} />
        <DialogActions onCancel={dismiss} busy={busy}>
          <Button type="submit" variant="filled" busy={busy} disabled={invalid}>
            {group ? 'Save group' : 'Create group'}
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

export function GroupSummary({ group }: { group: PlacementGroup }) {
  return (
    <Stack gap="xs" place="flex-1 min-w-0">
      <Covered what="value" as="h3" look="font-medium wrap-anywhere">
        {group.name} · {group.key}
      </Covered>
      <p className="text-sm">
        {group.servers} {group.servers === 1 ? 'server' : 'servers'} · {realtimeState(group)}
      </p>
      {group.locked && (
        <p className="text-sm text-on-surface-variant">
          {group.servers_locked
            ? 'Group settings and membership are managed in the config file.'
            : 'Group settings are managed in the config file. You can move servers here.'}
        </p>
      )}
      {group.require && group.require.length > 0 && (
        <p className="text-sm wrap-anywhere">
          Requires <Covered what="value">{group.require.join(', ')}</Covered>
        </p>
      )}
      {group.prefer && group.prefer.length > 0 && (
        <p className="text-sm wrap-anywhere">
          Prefers <Covered what="value">{group.prefer.join(', ')}</Covered>
        </p>
      )}
      {group.workers.map(worker => (
        <p className="text-sm wrap-anywhere text-on-surface-variant" key={worker.role}>
          {worker.role} · {worker.fallback ? 'Using fallback copies' : 'Eligible copies'} ·{' '}
          <Covered what="value">{worker.eligible.join(', ') || 'None'}</Covered>
        </p>
      ))}
    </Stack>
  )
}

function GroupServers({ group, refresh }: { group: PlacementGroup; refresh: () => void }) {
  const [load, source] = useAccountPages<string>(
    (cursor, signal) =>
      asked(
        ask.call(ops.placement_servers, { path: { key: group.key }, query: { cursor }, signal }),
        result => ({ items: result.servers, next: result.cursor })
      ),
    server => server,
    [group.key],
    { showEmpty: false }
  )
  const [move, setMove] = useState<{ name: string; to: string | null } | null>(null)
  useRefreshWhen(source, group)
  const { busy, error, submit, clear } = useOperatorAction()
  const close = () => {
    if (!busy) {
      clear()
      setMove(null)
    }
  }
  return (
    <Stack gap="sm">
      <h3 className="font-medium">Servers</h3>
      <Loaded load={load} what="servers in this group">
        {pages => (
          <>
            {!group.servers_locked && (
              <ServerSearch
                taken={pages.items}
                disabled={busy}
                onPick={server => setMove({ name: server.name, to: group.key })}
              />
            )}
            {pages.items.map(name => (
              <Row key={name} gap="sm" wrap>
                <Name of={serverCalled(name)} look="wrap-anywhere" place="flex-1 min-w-0" />
                {!group.servers_locked && (
                  <Button onClick={() => setMove({ name, to: null })}>Return to default</Button>
                )}
              </Row>
            ))}
            <More pages={pages} />
          </>
        )}
      </Loaded>
      {move && !group.servers_locked && (
        <Dialog title="Move server" onClose={close}>
          <Stack gap="md">
            <p className="wrap-anywhere">
              Move <Name of={serverCalled(move.name)} /> from its current placement to{' '}
              <Covered what="value">{move.to ?? 'default'}</Covered>?
            </p>
            <FieldError message={error} />
            <DialogActions busy={busy} onCancel={close}>
              <Button
                variant="filled"
                busy={busy}
                onClick={() =>
                  submit(
                    ask.call(ops.place_server, {
                      path: { name: move.name },
                      body: { group: move.to },
                    }),
                    () => {
                      setMove(null)
                      refresh()
                    }
                  )
                }
              >
                Move server
              </Button>
            </DialogActions>
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}

function GroupDetail({
  group,
  data,
  refresh,
}: {
  group: PlacementGroup
  data: PlacementGroups
  refresh: () => void
}) {
  const open = useStore(s => s.openAdmin)
  const [dialog, setDialog] = useState<'edit' | 'delete' | null>(null)
  const { busy, error, submit, clear } = useOperatorAction()
  const close = () => {
    if (!busy) {
      clear()
      setDialog(null)
    }
  }
  return (
    <Stack gap="lg">
      <Surface pad="md" gap="sm" radius="lg">
        <GroupSummary group={group} />
        {group.note && (
          <Covered what="value" as="p" look="text-sm wrap-anywhere">
            {group.note}
          </Covered>
        )}
        <p className="text-sm wrap-anywhere">
          File store · <Covered what="value">{group.store ?? 'Default'}</Covered>
          {' · '}App engine · <Covered what="value">{group.apps_db ?? 'Default'}</Covered>
        </p>
        <Row gap="sm" wrap>
          <Button disabled={group.locked} onClick={() => setDialog('edit')}>
            Edit group
          </Button>
          <Button onClick={() => open('copies')}>View copies</Button>
          <Button variant="danger" disabled={group.locked} onClick={() => setDialog('delete')}>
            Delete group
          </Button>
        </Row>
      </Surface>
      <GroupServers group={group} refresh={refresh} />
      {!group.locked && dialog === 'edit' && (
        <GroupForm
          data={data}
          group={group}
          close={close}
          saved={() => {
            setDialog(null)
            refresh()
          }}
        />
      )}
      {!group.locked && dialog === 'delete' && (
        <Dialog title="Delete placement group" onClose={close}>
          <Stack gap="md">
            <p className="wrap-anywhere">
              Delete <Covered what="value">{group.name}</Covered>? This returns {group.servers}{' '}
              {group.servers === 1 ? 'server' : 'servers'} to default placement.
            </p>
            <FieldError message={error} />
            <DialogActions busy={busy} onCancel={close}>
              <Button
                variant="danger"
                busy={busy}
                onClick={() =>
                  submit(
                    ask.call(ops.delete_placement_group, { path: { key: group.key } }),
                    () => open('placement'),
                    asked(ask.call(ops.placement_group, { path: { key: group.key } }), latest => {
                      if (
                        latest.locked ||
                        latest.name !== group.name ||
                        latest.servers !== group.servers
                      )
                        throw new Error('This group changed. Refresh before deleting it.')
                    })
                  )
                }
              >
                Delete group
              </Button>
            </DialogActions>
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}

export function GroupList({ data }: { data: PlacementGroups }) {
  const [creating, setCreating] = useState(false)
  const open = useStore(s => s.openAdmin)
  const own = data.groups.filter(g => g.realtime === 'own').length
  return (
    <Stack gap="md">
      <p className="text-sm text-on-surface-variant">
        Group servers to choose which copies handle their work. Servers outside a group use the
        default placement.
      </p>
      <Row gap="sm" wrap justify="between">
        <p className="text-sm">
          {data.groups.length} of {data.group_limit} groups · Own realtime {own} of {data.own_limit}
        </p>
        <Button
          icon={Plus}
          variant="filled"
          disabled={data.groups.length >= data.group_limit}
          onClick={() => setCreating(true)}
        >
          New group
        </Button>
      </Row>
      {data.groups.map(group => (
        <Surface key={group.key} pad="md" gap="sm" radius="lg">
          <GroupSummary group={group} />
          <Button place="self-start" onClick={() => open('placement', group.key)}>
            Manage group
          </Button>
        </Surface>
      ))}
      {creating && (
        <GroupForm
          data={data}
          close={() => setCreating(false)}
          saved={key => open('placement', key)}
        />
      )}
    </Stack>
  )
}

export function PlacementSection({ item }: { item: string | null }) {
  return (
    <OperatorPanel
      id="placement_groups"
      title="Placement groups"
      read={signal => ask.call(ops.placement_groups, { signal })}
    >
      {(data, refresh) => {
        if (item === null) return <GroupList data={data} />
        const group = data.groups.find(g => g.key === item)
        return group ? (
          <GroupDetail group={group} data={data} refresh={refresh} />
        ) : (
          <p role="alert">This group is no longer available.</p>
        )
      }}
    </OperatorPanel>
  )
}
