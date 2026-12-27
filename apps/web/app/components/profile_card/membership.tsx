'use client'

import { useId, useRef, useState } from 'react'
import { Plus } from 'lucide-react'
import { labelWith, serverCalled } from '../../lib/names'
import { roleEditable, type ActionInput, type JoinLine } from '../../lib/profile'
import type { Timeout } from '../../lib/timeouts'
import type { Role } from '../../lib/types'
import { Button, ListRow } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { useNameLabels } from '../name'
import { ColorDot, RoleChip } from '../role_chip'
import { TimeoutBadge } from '../timeout_dialog'
import { Masked } from '../ui'

const fmtDate = (ts: number) =>
  new Date(ts * 1000).toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  })

export function MembershipDates({
  hidden,
  created,
  timeout,
  join,
  ownServer,
}: {
  hidden: boolean
  created?: number
  timeout: Timeout | null
  join: JoinLine | null
  ownServer: boolean
}) {
  const say = useNameLabels()
  if (hidden && !timeout && !join) return null
  return (
    <Stack as="dl" gap="xs" text="sm" look="wrap-anywhere">
      {!hidden && (
        <Row align="baseline" gap="sm" wrap lineGap="none" justify="between">
          <dt className="text-on-surface-variant">Member since</dt>
          <dd className="text-on-surface">{created === undefined ? '…' : fmtDate(created)}</dd>
        </Row>
      )}
      {join && (
        <Row align="baseline" gap="sm" wrap lineGap="none" justify="between">
          <dt className="min-w-0 text-on-surface-variant">
            Joined{' '}
            <Covered
              what="place"
              title={
                say.hiding
                  ? undefined
                  : labelWith`Joined ${say(serverCalled(join.name, ownServer))}`
              }
            >
              <Masked text={join.name} own={ownServer} />
            </Covered>
          </dt>
          <dd className="text-on-surface">
            {join.joinedAt === null ? '…' : fmtDate(join.joinedAt)}
          </dd>
        </Row>
      )}
      {timeout && (
        <Row align="start" gap="sm" wrap justify="between">
          <dt className="min-w-0 text-on-surface-variant">
            Timed out
            {timeout.reason && (
              <>
                {' '}
                ·{' '}
                <Covered what="value">
                  <Masked text={timeout.reason} />
                </Covered>
              </>
            )}
          </dt>
          <dd>
            <TimeoutBadge t={timeout} />
          </dd>
        </Row>
      )}
    </Stack>
  )
}

export function MemberRoles({
  roles,
  addable,
  ownServer,
  edit,
  change,
  compact,
}: {
  roles: Role[]
  addable: Role[]
  ownServer: boolean
  edit: ActionInput | null
  change: (role: Role, assign: boolean) => void
  compact: boolean
}) {
  const [adding, setAdding] = useState(false)
  const [all, setAll] = useState(false)
  const id = useId()
  const toggle = useRef<HTMLButtonElement>(null)
  const say = useNameLabels()
  const collapse = compact && roles.length > 3
  const Title = compact ? 'h3' : 'h4'
  return (
    <Stack as="section" gap="xs" aria-label="Server roles">
      <Row gap="xs" justify="between" wrap>
        <Title className="text-xs font-medium text-on-surface-variant">
          {roles.length === 1 ? 'Role' : 'Roles'}
        </Title>
        {addable.length > 0 && (
          <Button
            icon={Plus}
            ref={toggle}
            aria-expanded={adding}
            aria-controls={id}
            onClick={() => setAdding(value => !value)}
          >
            Add role
          </Button>
        )}
      </Row>
      {roles.length > 0 && (
        <Row gap="xs" wrap>
          {(collapse && !all ? roles.slice(0, 3) : roles).map(role => (
            <RoleChip
              key={role.id}
              name={role.name}
              color={role.color}
              own={ownServer}
              remove={
                edit && roleEditable(edit, role, true)
                  ? {
                      label: labelWith`Remove ${say.covered(role.name, 'this role', ownServer)}`,
                      run: () => change(role, false),
                    }
                  : null
              }
            />
          ))}
          {collapse && (
            <Button aria-expanded={all} onClick={() => setAll(value => !value)}>
              {all ? 'Show fewer roles' : `Show all ${roles.length} roles`}
            </Button>
          )}
        </Row>
      )}
      {addable.length > 0 && (
        <div id={id} hidden={!adding}>
          {adding &&
            addable.map(role => (
              <ListRow
                key={role.id}
                onClick={() => {
                  setAdding(false)
                  toggle.current?.focus()
                  change(role, true)
                }}
                leading={<ColorDot color={role.color} />}
                label={<Masked text={role.name} own={ownServer} />}
                wrap
              />
            ))}
        </div>
      )}
    </Stack>
  )
}
