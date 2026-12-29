'use client'

import { useState, type SyntheticEvent } from 'react'
import { Crown, GripVertical, Trash2 } from 'lucide-react'
import { labelWith, notAName } from '../lib/names'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { Place } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import {
  roles as rolesFeature,
  type RoleEntry,
  type Roles,
  type RolesState,
} from '../lib/place/roles'
import { longPress } from './context_menu'
import { Button, IconButton, CheckRow } from './controls'
import { MessageTimerField, MessageTimerHelp } from './disappearing'
import { dragScope } from './drag'
import { Row, Stack, Surface } from './layout'
import { Name, useNameLabels } from './name'
import { PermGroups } from './perm_groups'
import { FollowButton, RoleTabs, ShownRow, keyMoves, type RolesTab } from './role_order_tools'
import { RoleLooksFields } from './role_looks_fields'
import { ColorSwatch, RoleCreateForm, RoleNameForm } from './settings_fields'
import { hasAuthenticator } from '../lib/identity/protections'
import { useStore } from '../lib/client/react'
import { SetUpCodes } from './server_safety'
import { Masked } from './ui'
import { usePermissionRules } from './use_permission_rules'

// Keeps a press on a field of a role row from opening the row's menu.
const stop = (e: SyntheticEvent) => e.stopPropagation()
const keepPress = { onPointerDown: stop, onTouchStart: stop, onContextMenu: stop }

const NO_COLOR = '#99aab5'
const ZONE = 'roles'

const Line = ({ children }: { children: string }) => (
  <p className="text-xs text-on-surface-variant">{children}</p>
)

function RoleRow({ roles, r, own }: { roles: Roles; r: RoleEntry; own: boolean }) {
  const say = useNameLabels()
  const hasCodes = useStore(s => hasAuthenticator(s.me))
  const [open, setOpen] = useState(false)
  const menu = (x: number, y: number) => roles.menu(r.key, x, y)
  const press = r.movable
    ? longPress(menu, {
        group: 'roles',
        key: r.key,
        zones: z => z === ZONE,
        onDrop: ({ index }) => roles.move(r.key, index),
      })
    : longPress(menu)
  const named = say.covered(r.name, 'this role', own)
  return (
    <div
      {...press}
      data-drag-box
      data-role={r.name}
      aria-label={named}
      {...keyMoves(
        () => roles.step(r.key, 'up'),
        () => roles.step(r.key, 'down')
      )}
      className="rounded-xl outline-none focus-visible:ring-2 focus-visible:ring-primary"
    >
      <Surface pad="sm" gap="xs" tone="base" radius="lg">
        <Row gap="sm">
          {r.movable && (
            <span
              title="Drag to reorder"
              aria-hidden
              className="flex shrink-0 cursor-grab text-on-surface-variant"
            >
              <GripVertical size={16} />
            </span>
          )}
          {r.fields ? (
            <Row {...keepPress} gap="sm" wrap place="flex-1">
              <ColorSwatch
                initial={r.color ?? NO_COLOR}
                locked={r.locked}
                onCommit={c => roles.recolor(r.key, c)}
              />
              <RoleNameForm
                initial={r.name}
                locked={r.locked}
                onRename={name => roles.rename(r.key, name)}
              />
            </Row>
          ) : (
            <>
              <span
                aria-hidden
                className="h-5 w-5 shrink-0 rounded-full"
                style={{ backgroundColor: r.color ?? 'var(--color-outline)' }}
              />
              <span className="min-w-0 flex-1 truncate text-sm font-medium">
                <Masked text={r.name} own={own} />
              </span>
            </>
          )}
          {r.deletable && (
            <span title={r.deleteBlock ?? undefined} className="shrink-0">
              <IconButton
                icon={Trash2}
                label={labelWith`Delete ${named}`}
                tooltip={r.deleteBlock === null ? undefined : notAName(r.deleteBlock)}
                tone="danger"
                size="sm"
                onClick={() => roles.remove(r.key)}
                disabled={r.deleteBlock !== null}
              />
            </span>
          )}
        </Row>
        <Row {...keepPress} gap="sm" wrap lineGap="2xs">
          {r.mentionable !== null && (
            <Stack gap="none" place="grow basis-48">
              <CheckRow
                title={
                  r.mentionBlock ?? 'Members without Mention everyone and roles can mention it too'
                }
                checked={r.mentionable}
                disabled={r.mentionBlock !== null}
                onChange={() => roles.setMentionable(r.key, !r.mentionable)}
                label="Allow anyone to mention this role"
              />
            </Stack>
          )}
          {r.holders !== null && (
            <p className="text-xs text-on-surface-variant">
              {r.holders} {r.holders === 1 ? 'member' : 'members'}
            </p>
          )}
          <Button
            type="button"
            place="ml-auto"
            onClick={() => setOpen(o => !o)}
            aria-expanded={open}
          >
            {open ? 'Hide permissions' : 'Permissions'}
          </Button>
        </Row>
        {r.requiresTotp !== undefined && roles.setRequiresTotp && (
          <Stack gap="xs" {...keepPress}>
            <CheckRow
              label="Needs two-factor"
              line="Members without two-factor don’t get this role’s permissions."
              checked={r.requiresTotp}
              disabled={r.locked !== null || (!hasCodes && !r.requiresTotp)}
              onChange={on => roles.setRequiresTotp?.(r.key, on)}
            />
            {!hasCodes && !r.requiresTotp && !r.locked && <SetUpCodes />}
          </Stack>
        )}
        {(r.locked === null || r.disappearSeconds > 0) && (
          <Stack gap="none" {...keepPress}>
            <MessageTimerField
              scope="role"
              locked={r.locked}
              current={r.disappearSeconds}
              save={seconds => roles.setTimer(r.key, seconds)}
            />
          </Stack>
        )}
        {open && (
          <span {...keepPress} className="block">
            <PermGroups
              items={roles.state.get().items}
              value={r.bits}
              locked={r.locked}
              blockOf={next => roles.blockOf(r.key, next)}
              onChange={next => roles.setBits(r.key, next)}
            />
          </span>
        )}
        <span {...keepPress} className="block">
          <RoleLooksFields
            name={r.name}
            icon={r.icon}
            hoist={r.hoist}
            tint={r.tint}
            locked={r.locked}
            onChange={patch => roles.restyle(r.key, patch)}
          />
        </span>
        {(r.locked ?? r.deleteBlock) && <Line>{(r.locked ?? r.deleteBlock)!}</Line>}
      </Surface>
    </div>
  )
}

function Everyone({
  roles,
  everyone,
}: {
  roles: Roles
  everyone: NonNullable<RolesState['everyone']>
}) {
  const [open, setOpen] = useState(false)
  return (
    <Surface data-role="@everyone" pad="sm" gap="xs" tone="base" radius="lg">
      <Row gap="sm" wrap lineGap="2xs" place="min-h-9">
        <span className="min-w-0 grow basis-24 text-sm font-medium wrap-anywhere">@everyone</span>
        <span className="text-xs text-on-surface-variant">Every member</span>
        <Button type="button" place="ml-auto" onClick={() => setOpen(o => !o)} aria-expanded={open}>
          {open ? 'Hide permissions' : 'Permissions'}
        </Button>
      </Row>
      {open && (
        <PermGroups
          items={everyone.items}
          value={everyone.bits}
          locked={everyone.locked}
          blockOf={next => roles.blockOf(null, next)}
          onChange={next => roles.setBits(null, next)}
        />
      )}
    </Surface>
  )
}

function Body({ roles }: { roles: Roles }) {
  const s = useLive(roles.state)
  const say = useNameLabels()
  const [tab, setTab] = useState<RolesTab>('rank')
  if (!s.ready) return null
  const first = s.fixed[0] ?? s.movable[0]
  return (
    <Stack data-roles-section gap="sm">
      {s.orderNotice && (
        <Surface data-order-notice pad="md" inset="bar" tone="secondary" radius="lg">
          <Row gap="sm" wrap>
            <span className="min-w-0 grow basis-48 text-sm">
              Role order now decides who can moderate whom. Check the order, then confirm it.
            </span>
            <Button type="button" onClick={roles.confirmOrder}>
              Confirm
            </Button>
          </Row>
        </Surface>
      )}
      {s.tabs && <RoleTabs tab={tab} onTab={setTab} />}
      {s.owners && (
        <Surface data-owners pad="sm" tone="base" radius="lg">
          <Row gap="sm" wrap>
            <span title="Owners" aria-hidden className="flex shrink-0 text-tertiary">
              <Crown size={16} />
            </span>
            <Stack as="span" gap="none" place="grow basis-24">
              <span className="text-sm font-medium">Owners</span>
              <Name of={s.owners} look="truncate text-xs text-on-surface-variant" />
            </Stack>
            <span className="text-xs text-on-surface-variant">Every permission</span>
          </Row>
        </Surface>
      )}
      {tab === 'rank' ? (
        <>
          {first && <MessageTimerHelp />}
          {s.fixed.map(r => (
            <RoleRow key={r.key} roles={roles} r={r} own={s.own} />
          ))}
          {s.movable.length > 0 && (
            <div ref={dragScope}>
              <Stack data-drop-zone={ZONE} gap="sm">
                {s.movable.map(r => (
                  <RoleRow key={r.key} roles={roles} r={r} own={s.own} />
                ))}
              </Stack>
            </div>
          )}
          {s.everyone && <Everyone roles={roles} everyone={s.everyone} />}
          {s.canCreate && <RoleCreateForm maxLength={s.nameMax} onCreate={roles.create} />}
          {s.note && <Line>{s.note}</Line>}
        </>
      ) : (
        <>
          {first && <FollowButton run={roles.step(first.key, 'show_ranked')} />}
          {s.shown.map(r => {
            const named = say.covered(r.name, 'this role', s.own)
            return (
              <ShownRow
                key={r.key}
                name={<Masked text={r.name} own={s.own} />}
                swatch={r.color ?? undefined}
                up={{ text: labelWith`Show ${named} higher`, run: roles.step(r.key, 'show_up') }}
                down={{ text: labelWith`Show ${named} lower`, run: roles.step(r.key, 'show_down') }}
                menu={longPress((x, y) => roles.menu(r.key, x, y))}
              />
            )
          })}
          <Line>The member list shows roles in this order. Role order still decides rank.</Line>
        </>
      )}
    </Stack>
  )
}

// The roles of a server or a room in its settings.
export function RolesSection({ place }: { place: Place }) {
  const here = featureAt(rolesFeature, place)
  return isUnsupported(here) ? null : <RolesEditorOf roles={here} />
}

// The same editor over roles a caller builds (a staff page's copy of a server's details).
export function RolesEditorOf({ roles }: { roles: Roles }) {
  const ready = usePermissionRules()
  return ready ? <Body roles={roles} /> : null
}
