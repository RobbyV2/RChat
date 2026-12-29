'use client'

import { useState } from 'react'
import { useStore } from '../lib/client/react'
import { ArrowUp, Trash2 } from 'lucide-react'
import { liveSwitcherRows } from '../lib/client/switcher_rows'
import { accountLabel, instanceName, labelWith, p2pName } from '../lib/names'
import { proxyTag, type ProxyTag, type ProxyRule } from '../lib/platform/network'
import { longPress, useMedia } from './context_menu'
import { Button, IconButton, ListRow, Select, TextField } from './controls'
import { Covered } from './covered'
import { Grid, Inset, Row, Stack } from './layout'
import { NameSelect, useNameLabels } from './name'
import { SettingNotes } from './settings_fields'
import { DialogActions, Sheet, smallFieldCls } from './ui'
import { networkStatus } from '../lib/platform/network_status'

const routes = { direct: 'No proxy', system: 'System settings', chain: 'My proxy chain' }

function useOwners() {
  const label = useNameLabels()
  const [groups] = useState(() => liveSwitcherRows().groups)
  return groups.flatMap(group =>
    group.rows.map(row => ({
      tag: proxyTag((row.username ?? '~guest') + '@' + group.host, row.local),
      name: (index: number) =>
        label.line(
          row.local ? labelWith`P2P identity ${index + 1}` : labelWith`Account ${index + 1}`,
          () =>
            labelWith`${label(row.local ? p2pName(row.display, true) : accountLabel(row.display))} · ${label(instanceName(group.name))}`
        ),
    }))
  )
}

type Owners = ReturnType<typeof useOwners>

function EditRule({
  initial,
  owners,
  close,
  apply,
  remove,
  move,
}: {
  initial: ProxyRule
  owners: Owners
  close: () => void
  apply: (rule: ProxyRule) => void
  remove?: () => void
  move?: () => void
}) {
  const [host, setHost] = useState(initial.host ?? '')
  const [scope, setScope] = useState<ProxyTag['kind'] | 'all'>(initial.tag?.kind ?? 'all')
  const [id, setId] = useState(initial.tag?.id ?? '')
  const [route, setRoute] = useState(initial.use)
  const choices = owners.filter(o => o.tag.kind === scope)
  const empty = scope === 'all' ? !host.trim() : !id
  const phone = useMedia('(max-width: 767px)')
  const finish = () => {
    if (empty) return
    apply({
      ...(host.trim() ? { host: host.trim() } : {}),
      ...(scope === 'all' ? {} : { tag: { kind: scope, id } }),
      use: route,
    })
    close()
  }
  return (
    <Sheet
      sheet={phone}
      scroll
      aria-label={remove ? 'Edit exception' : 'Add an exception'}
      onClose={close}
    >
      <Inset pad="lg" gap="lg" look="@container">
        <Row gap="sm" justify="between" wrap>
          <h2 className="text-base font-medium">
            {remove ? 'Edit exception' : 'Add an exception'}
          </h2>
          {(move || remove) && (
            <Row gap="sm">
              {move && (
                <IconButton
                  label="Move up"
                  icon={ArrowUp}
                  onClick={() => {
                    move()
                    close()
                  }}
                />
              )}
              {remove && (
                <IconButton
                  label="Remove exception"
                  icon={Trash2}
                  onClick={() => {
                    remove()
                    close()
                  }}
                />
              )}
            </Row>
          )}
        </Row>
        <TextField
          label="Host or domain (start with a dot for every subdomain)"
          autoCapitalize="none"
          spellCheck={false}
          autoComplete="off"
          value={host}
          onChange={e => setHost(e.target.value)}
        />
        <Grid gap="md" cols={1} look="@sm:grid-cols-2">
          <Select
            label="For"
            value={scope}
            onChange={e => {
              const kind = e.target.value as typeof scope
              setScope(kind)
              setId(owners.find(o => o.tag.kind === kind)?.tag.id ?? '')
            }}
          >
            <option value="all">Everything</option>
            <option value="account">An account</option>
            <option value="identity">A P2P identity</option>
          </Select>
          <Select
            label="Use"
            value={route}
            onChange={e => setRoute(e.target.value as ProxyRule['use'])}
          >
            {Object.entries(routes).map(([value, name]) => (
              <option key={value} value={value}>
                {name}
              </option>
            ))}
          </Select>
        </Grid>
        {scope !== 'all' && (
          <Stack as="label" gap="xs">
            <span className="text-xs text-on-surface-variant">
              {scope === 'account' ? 'Account' : 'P2P identity'}
            </span>
            <NameSelect
              className={smallFieldCls}
              value={id}
              disabled={!choices.length}
              onChange={e => setId(e.target.value)}
            >
              {!choices.some(o => o.tag.id === id) && (
                <option value={id}>
                  {id ? 'Previously saved selection' : 'No saved selection'}
                </option>
              )}
              {choices.map((o, i) => (
                <option key={o.tag.id} value={o.tag.id}>
                  {o.name(i)}
                </option>
              ))}
            </NameSelect>
          </Stack>
        )}
        <DialogActions onCancel={close}>
          <Button variant="filled" disabled={empty} onClick={finish}>
            Done
          </Button>
        </DialogActions>
      </Inset>
    </Sheet>
  )
}

export function ProxyExceptions({
  rules,
  update,
}: {
  rules: ProxyRule[]
  update: (rules: ProxyRule[]) => void
}) {
  const requested = useStore(
    s => s.activeDialog?.kind === 'settings' && s.activeDialog.focus === 'proxy_exception'
  )
  const [editing, setEditing] = useState<number | null>(requested ? rules.length : null)
  const owners = useOwners()
  const issue = networkStatus.get().issue
  return (
    <Stack gap="xs">
      <SettingNotes>
        <p className="text-sm text-on-surface-variant">
          Accounts on the same instance share its route, except their calls, P2P links and Tor or
          I2P addresses.
        </p>
        <p className="text-sm">This device (localhost) always connects directly.</p>
      </SettingNotes>
      {rules.map((rule, i) => {
        const candidates = owners.filter(o => o.tag.kind === rule.tag?.kind)
        const at = candidates.findIndex(o => o.tag.id === rule.tag?.id)
        const who = rule.tag
          ? (candidates[at]?.name(at) ?? 'Previously saved selection')
          : 'Everything'
        return (
          <ListRow
            key={i}
            label={rule.host ? <Covered what="address">{rule.host}</Covered> : who}
            description={
              <Row as="span" gap="sm" lineGap="3xs" wrap justify="between">
                {rule.host && <span>{who}</span>}
                <span className="ml-auto">{routes[rule.use]}</span>
              </Row>
            }
            wrap
            chevron
            aria-haspopup="dialog"
            {...longPress(() => setEditing(i))}
            onClick={() => setEditing(i)}
          />
        )
      })}
      <SettingNotes>
        <Row gap="sm" wrap>
          <Button
            onClick={() => setEditing(rules.length)}
            disabled={rules.length >= 64}
            aria-haspopup="dialog"
          >
            Add an exception
          </Button>
        </Row>
      </SettingNotes>
      {editing !== null && (
        <EditRule
          initial={
            rules[editing] ?? {
              use: 'direct',
              host: requested && issue?.kind === 'blocked' ? issue.host : undefined,
            }
          }
          owners={owners}
          close={() => setEditing(null)}
          apply={rule => {
            const next = [...rules]
            next[editing] = rule
            update(next)
          }}
          remove={
            editing < rules.length ? () => update(rules.filter((_, i) => i !== editing)) : undefined
          }
          move={
            editing > 0 && editing < rules.length
              ? () => {
                  const next = [...rules]
                  next.splice(editing - 1, 0, ...next.splice(editing, 1))
                  update(next)
                }
              : undefined
          }
        />
      )}
    </Stack>
  )
}
