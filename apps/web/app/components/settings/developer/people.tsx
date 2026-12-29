'use client'

import { useState } from 'react'
import type { ApplicationPerson, ApplicationRole, RemovedSetting } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount } from '../../../lib/client/react'
import { personCalled } from '../../../lib/names'
import { Button, Select } from '../../controls'
import { Grid, Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useRefreshWhen } from '../../loaded'
import { Name, NameInput } from '../../name'
import { fieldCls, Masked } from '../../ui'
import type { Editor } from './editor'
import { ProposalCard } from './proposal'
import { ApplicationServers } from './servers'

type Members = { editor: Editor; members: ApplicationPerson[] }
const date = (at: number) => new Date(at * 1000).toLocaleString()

export function AppPeople({ editor, members, back }: Members & { back(): void }) {
  const { application } = editor.detail
  const { id } = application
  const account = useAccount()
  const [username, setName] = useState('')
  const [role, pick] = useState<ApplicationRole>('developer')
  return (
    <Stack gap="lg">
      <Stack gap="sm">
        <h3 className="font-medium">People with access</h3>
        {members.map(person => {
          const own = person.uid === application.member_id
          const title = own
            ? 'Leave application'
            : person.state === 'invited'
              ? 'Cancel invitation'
              : 'Remove member'
          return (
            <Row gap="sm" wrap key={person.uid}>
              <Stack gap="2xs" place="grow basis-40" look="wrap-anywhere">
                <Name of={personCalled(person.display_name)} />
                <span className="text-sm text-on-surface-variant">
                  {person.role} · {person.state}
                  {person.expires_at && ' · Expires ' + date(person.expires_at)}
                </span>
              </Stack>
              {(own || editor.owner) && (
                <Button
                  variant="danger"
                  onClick={() =>
                    editor.confirm(
                      title,
                      own
                        ? 'You’ll lose access to this application.'
                        : 'This person will lose their access once the change takes effect.',
                      async () => {
                        const result = await sendTo(
                          account,
                          ask.call(ops.remove_application_member, { path: { id, uid: person.uid } })
                        )
                        if (own && result.status === 'applied') back()
                        return result
                      }
                    )
                  }
                >
                  {title}
                </Button>
              )}
            </Row>
          )
        })}
      </Stack>
      {editor.owner && (
        <Stack gap="sm" look="@container">
          <Grid cols={1} gap="sm" align="end" look="@xl:grid-cols-2">
            <Stack as="label" gap="xs">
              <span className="text-sm">Invite by username</span>
              <NameInput
                autoComplete="off"
                className={fieldCls}
                value={username}
                onChange={e => setName(e.target.value)}
              />
            </Stack>
            <Select
              label="Role"
              value={role}
              onChange={e => pick(e.target.value as ApplicationRole)}
            >
              <option value="owner">Owner · equal control</option>
              <option value="developer">Developer · edit the description</option>
              <option value="viewer">Viewer · read settings</option>
            </Select>
          </Grid>
          <Button
            place="self-start"
            disabled={!username.trim()}
            onClick={() =>
              editor.apply(() =>
                sendTo(
                  account,
                  ask.call(ops.invite_application_member, {
                    path: { id },
                    body: { username: username.trim(), role },
                  })
                )
              )
            }
          >
            {role === 'owner' && editor.saveLabel === 'Propose' ? 'Propose invitation' : 'Invite'}
          </Button>
        </Stack>
      )}
      <ApplicationServers editor={editor} />
    </Stack>
  )
}

const removalName = (value: RemovedSetting) => {
  switch (value.kind) {
    case 'pause':
      return 'Pause'
    case 'scope':
      return value.scope
    case 'redirect':
      return value.uri
    case 'secret':
      return 'Revoked client secret'
  }
}

function Removals({ editor }: { editor: Editor }) {
  const id = editor.detail.application.id
  const account = useAccount()
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_removals, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, editor.revision)
  return (
    <Stack gap="sm">
      <h3 className="font-medium">Recent removals</h3>
      <Loaded load={load} what="recent removals" empty="Nothing to restore.">
        {rows =>
          rows.length ? (
            rows.map(row => (
              <Surface key={row.id} tone="low" radius="md" pad="md" gap="xs">
                <span className="wrap-anywhere">
                  <Masked text={removalName(row.removed)} />
                </span>
                <p className="text-sm">Restorable until {date(row.expires_at)}</p>
                <Button
                  place="self-start"
                  onClick={() => {
                    if (row.removed.kind === 'secret')
                      editor.credential({ kind: 'restore', key: row.id })
                    else
                      editor.apply(async () => {
                        await sendTo(
                          account,
                          ask.call(ops.restore_application, { path: { id, key: row.id }, body: {} })
                        )
                      })
                  }}
                >
                  {row.removed.kind === 'secret' ? 'Issue replacement' : 'Restore'}
                </Button>
              </Surface>
            ))
          ) : (
            <p>Nothing to restore.</p>
          )
        }
      </Loaded>
    </Stack>
  )
}

export function Proposals({ editor, members }: Members) {
  const { id, member_id } = editor.detail.application
  const account = useAccount()
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_proposals, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, editor.revision)
  return (
    <Stack gap="lg">
      <Loaded load={load} what="proposals" empty="No proposals yet.">
        {items =>
          !items.length ? (
            <p>No proposals yet.</p>
          ) : (
            items.map(p => (
              <ProposalCard
                key={p.id}
                proposal={p}
                members={members}
                vote={
                  editor.owner && p.voters.includes(member_id)
                    ? yes =>
                        editor.apply(() =>
                          sendTo(
                            account,
                            ask.call(ops.vote_application, {
                              path: { id, key: p.id },
                              body: { yes },
                            })
                          )
                        )
                    : undefined
                }
              />
            ))
          )
        }
      </Loaded>
      {editor.owner && <Removals editor={editor} />}
    </Stack>
  )
}
