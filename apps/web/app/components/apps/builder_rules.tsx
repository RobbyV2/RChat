import { useState } from 'react'
import { ruleChoices, testRule, type TestMember } from '../../lib/apps/builder_rules'
import type { AppDefinition, Collection } from '../../lib/apps/installed'
import { notAName } from '../../lib/label'
import { Button, CheckRow, Select, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import type { ChangeCollection } from './builder_data'
import { appSummary, FieldGrid } from './view_layout'

type Roles = NonNullable<AppDefinition['roles']>
type Privileges = NonNullable<AppDefinition['privileges']>
type Group = Collection['update'][number]

function RulePicker({
  label,
  value,
  roles,
  change,
}: {
  label: string
  value: string
  roles: Roles
  change: (rule: string) => void
}) {
  const [raw, setRaw] = useState(false)
  const options = [
    ...ruleChoices,
    ...roles.map(r => ['me.role(' + JSON.stringify(r.name) + ')', 'Role · ' + r.label]),
  ]
  const simple = options.some(([rule]) => rule === value)
  const text = raw || !simple
  const invalid = testRule(value) === undefined
  return (
    <Stack gap="2xs">
      {text ? (
        <TextField
          label={notAName(label)}
          value={value}
          wrong={invalid}
          maxLength={2048}
          mono
          spellCheck={false}
          onChange={e => change(e.target.value)}
        />
      ) : (
        <Select label={notAName(label)} value={value} onChange={e => change(e.target.value)}>
          {options.map(([rule, title], i) => (
            <option key={i} value={rule}>
              {title}
            </option>
          ))}
        </Select>
      )}
      <Row gap="xs" wrap>
        {text && !simple ? (
          <Select
            label="Replace expression"
            value=""
            onChange={e => {
              change(e.target.value)
              setRaw(false)
            }}
          >
            <option value="" disabled>
              Choose a preset
            </option>
            {options.map(([rule, title], i) => (
              <option key={i} value={rule}>
                {title}
              </option>
            ))}
          </Select>
        ) : (
          <Button onClick={() => setRaw(!text)}>{text ? 'Show choices' : 'Edit as text'}</Button>
        )}
        {invalid && <p className="text-sm text-error">Check this expression before saving.</p>}
      </Row>
    </Stack>
  )
}

function FieldGroups({
  collection,
  masks,
  roles,
  change,
  original,
}: {
  original?: Collection
  collection: Collection
  masks: boolean
  roles: Roles
  change: ChangeCollection
}) {
  const groups = masks ? (collection.see_fields ?? []) : collection.update
  const set = (next: Group[]) => change({ ...collection, [masks ? 'see_fields' : 'update']: next })
  const names = collection.fields.map(f => f.name)
  if (masks) names.push('author')
  return (
    <Stack gap="sm">
      <h4 className="font-medium">{masks ? 'Hidden fields' : 'Edit permissions'}</h4>
      <p className="text-sm text-on-surface-variant">
        {masks
          ? 'Only people who pass every visibility rule for a field can see or change it. Other people can still tell when the record changes.'
          : 'Each changed field needs a matching rule. With no rules, nobody can edit records.'}
      </p>
      {groups.map((group, i) => {
        const patch = (g: Partial<Group>) =>
          set(groups.map((old, j) => (i === j ? { ...old, ...g } : old)))
        const { fields } = group
        const locked =
          masks &&
          !!original?.see_fields?.some(
            g => g.rule === group.rule && JSON.stringify(g.fields) === JSON.stringify(group.fields)
          )
        return (
          <Surface
            key={i}
            as="fieldset"
            disabled={locked}
            pad="md"
            gap="sm"
            radius="lg"
            tone="low"
            border
            look="@container"
          >
            {locked && <p>Existing visibility rules are kept to protect earlier records.</p>}
            <RulePicker
              label={masks ? 'Who can see these fields?' : 'Who can edit these fields?'}
              value={group.rule}
              roles={roles}
              change={rule => patch({ rule })}
            />
            {!masks && (
              <CheckRow
                label="All current and future fields"
                checked={fields === '*'}
                onChange={all => patch({ fields: all ? '*' : names })}
              />
            )}
            {fields !== '*' && (
              <Grid cols={1} gap="xs" lineGap="none" look="@sm:grid-cols-2">
                {names.map((name, j) => (
                  <CheckRow
                    key={j}
                    label={name}
                    checked={fields.includes(name)}
                    onChange={checked =>
                      patch({
                        fields: checked ? [...fields, name] : fields.filter(k => k !== name),
                      })
                    }
                  />
                ))}
              </Grid>
            )}
            <Button variant="danger" onClick={() => set(groups.filter((_, j) => j !== i))}>
              {masks ? 'Remove visibility rule' : 'Remove edit rule'}
            </Button>
          </Surface>
        )
      })}
      {masks && original ? (
        <p>Visibility rules can only be added to new collections.</p>
      ) : (
        <Button
          variant="tonal"
          disabled={groups.length >= 128}
          onClick={() => set([...groups, { fields: masks ? [names[0]] : '*', rule: 'false' }])}
        >
          {masks ? 'Add visibility rule' : 'Add edit rule'}
        </Button>
      )}
    </Stack>
  )
}

export function Permissions({
  collection: c,
  roles,
  change,
  setRoles,
  privileges = [],
  setPrivileges,
  original,
}: {
  original?: Collection
  collection: Collection
  roles: Roles
  change: ChangeCollection
  setRoles: (roles: Roles) => void
  privileges?: Privileges
  setPrivileges?: (privileges: Privileges) => void
}) {
  return (
    <Stack gap="md">
      <p className="text-sm text-on-surface-variant">
        Combine permissions with <code>&amp;&amp;</code> (and), <code>||</code> (or) and
        parentheses. For example, <code>author == me || me.admin</code> allows the author or an
        admin.
      </p>
      <details>
        <summary className={appSummary}>App roles ({roles.length})</summary>
        <Stack gap="sm">
          {roles.map((role, i) => {
            const patch = (change: Partial<Roles[number]>) =>
              setRoles(roles.map((old, j) => (i === j ? { ...old, ...change } : old)))
            return (
              <FieldGrid key={i}>
                <TextField
                  label="Role name"
                  value={role.name}
                  onChange={e => patch({ name: e.target.value })}
                />
                <TextField
                  label="Role label"
                  value={role.label}
                  onChange={e => patch({ label: e.target.value })}
                />
                <Select
                  label="Give this role to"
                  value={role.bind ?? 'none'}
                  onChange={e => patch({ bind: e.target.value as Roles[number]['bind'] })}
                >
                  <option value="none">Nobody by default</option>
                  <option value="everyone">Everyone</option>
                  <option value="admins">Admins</option>
                  <option value="owner">The owner</option>
                </Select>
                <Button variant="danger" onClick={() => setRoles(roles.filter((_, j) => i !== j))}>
                  Remove role
                </Button>
              </FieldGrid>
            )
          })}
          <Button
            disabled={roles.length >= 32}
            onClick={() =>
              setRoles([
                ...roles,
                { name: 'role_' + (roles.length + 1), label: 'New role', bind: 'none' },
              ])
            }
          >
            Add role
          </Button>
        </Stack>
      </details>
      {setPrivileges && (
        <details>
          <summary className={appSummary}>Record privileges ({privileges.length})</summary>
          <Stack gap="sm">
            <p className="text-sm">
              A manager can grant a privilege on a record they can see. Only a rule that uses it
              gives access. For example, <code>author == me || me.can("view")</code> lets the author
              and invited readers see a record.
            </p>
            {privileges.map((priv, i) => (
              <Stack gap="xs" key={i}>
                <FieldGrid>
                  <TextField
                    label="Privilege name"
                    value={priv.name}
                    maxLength={40}
                    onChange={e =>
                      setPrivileges(
                        privileges.map((p, j) => (j === i ? { ...p, name: e.target.value } : p))
                      )
                    }
                  />
                  <TextField
                    label="Display label"
                    value={priv.label ?? ''}
                    maxLength={160}
                    onChange={e =>
                      setPrivileges(
                        privileges.map((p, j) =>
                          j === i ? { ...p, label: e.target.value || undefined } : p
                        )
                      )
                    }
                  />
                </FieldGrid>
                <Button
                  place="self-start"
                  variant="danger"
                  onClick={() => setPrivileges(privileges.filter((_, j) => j !== i))}
                >
                  Remove privilege
                </Button>
              </Stack>
            ))}
            <Button
              disabled={privileges.length >= 32}
              onClick={() =>
                setPrivileges([
                  ...privileges,
                  {
                    name: privileges.length ? 'permission_' + (privileges.length + 1) : 'view',
                    label: 'View',
                  },
                ])
              }
            >
              Add privilege
            </Button>
          </Stack>
        </details>
      )}
      <Select
        label="Record replies"
        value={c.thread?.reply ?? ''}
        onChange={e =>
          change({ ...c, thread: e.target.value ? { reply: e.target.value } : undefined })
        }
      >
        <option value="">Off</option>
        <option value="true">Everyone who can read the record</option>
        <option value="author == me">Record author</option>
        <option value="me.admin">App managers</option>
        <option value="false">Read only</option>
      </Select>
      <RulePicker
        label="Who can see a record?"
        roles={roles}
        value={c.see}
        change={see => change({ ...c, see })}
      />
      <RulePicker
        label="Who can create a record?"
        roles={roles}
        value={c.create}
        change={create => change({ ...c, create })}
      />
      <RulePicker
        label="Who can delete a record?"
        roles={roles}
        value={c.delete}
        change={rule => change({ ...c, delete: rule })}
      />
      <FieldGroups collection={c} roles={roles} masks={false} change={change} />
      <FieldGroups collection={c} roles={roles} masks original={original} change={change} />
    </Stack>
  )
}

export function RuleTester({
  collection,
  roles,
  privileges = [],
}: {
  collection: Collection
  roles: Roles
  privileges?: Privileges
}) {
  const [held, hold] = useState<string[]>([])
  const [as, setAs] = useState('member')
  const [author, setAuthor] = useState(false)
  const member: TestMember = {
    admin: as === 'admin' || as === 'owner',
    owner: as === 'owner',
    author,
    privileges: held,
    roles: roles
      .filter(
        r =>
          as === 'role.' + r.name ||
          r.bind === 'everyone' ||
          (r.bind === 'admins' && (as === 'admin' || as === 'owner')) ||
          (r.bind === 'owner' && as === 'owner')
      )
      .map(r => r.name),
  }
  const rows = [
    ['See', collection.see],
    ['Create', collection.create],
    ['Delete', collection.delete],
    ...collection.update.map(g => [
      'Edit ' + (g.fields === '*' ? 'all fields' : g.fields.join(', ')),
      g.rule,
    ]),
    ...(collection.see_fields ?? []).map(g => [
      'See ' + (g.fields === '*' ? 'all fields' : g.fields.join(', ')),
      g.rule,
    ]),
  ]
  return (
    <Stack gap="sm" as="section" aria-label="Rule tester">
      <h4 className="font-medium">Rule tester</h4>
      <Select label="View as" value={as} onChange={e => setAs(e.target.value)}>
        <option value="member">Member</option>
        <option value="admin">Admin</option>
        <option value="owner">Owner</option>
        {roles.map((r, i) => (
          <option key={i} value={'role.' + r.name}>
            {r.label}
          </option>
        ))}
      </Select>
      {privileges.map((priv, i) => (
        <CheckRow
          key={i}
          label={notAName('Granted ' + priv.name)}
          checked={held.includes(priv.name)}
          onChange={checked =>
            hold(checked ? [...held, priv.name] : held.filter(n => n !== priv.name))
          }
        />
      ))}
      <CheckRow label="This person wrote the record" checked={author} onChange={setAuthor} />
      <p className="text-sm text-on-surface-variant">
        Each rule is tested separately. The server checks all permissions and field limits when
        saving records.
      </p>
      {rows.map(([operation, rule], i) => {
        const result = testRule(rule, operation === 'Create' ? { ...member, author: true } : member)
        return (
          <Stack gap="2xs" key={i} look="wrap-anywhere">
            <Row gap="xs" wrap justify="between">
              <Masked text={operation} />
              <strong>{result === undefined ? 'Check rule' : result ? 'Pass' : 'Fail'}</strong>
            </Row>
            <code className="text-sm">
              <Masked text={rule} />
            </code>
          </Stack>
        )
      })}
    </Stack>
  )
}
