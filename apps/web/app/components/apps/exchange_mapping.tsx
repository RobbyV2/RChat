import { useState } from 'react'
import {
  mapCollection,
  SKIP_COLLECTION,
  type FieldMap,
  type FormerMember,
  type MigrationPlan,
} from '../../lib/apps/exchange_migration'
import type { ImportSource } from '../../lib/apps/exchange_rows'
import type { AppDefinition } from '../../lib/apps/installed'
import { labelOf } from '../../lib/apps/records'
import { useMask } from '../../lib/store'
import { Button, CheckRow, Select } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { FieldGrid } from './view_layout'

export function FieldMappings({
  source,
  maps,
  definition,
  change,
}: {
  source: ImportSource
  maps: FieldMap[]
  definition: AppDefinition
  change: (maps: FieldMap[]) => void
}) {
  const mask = useMask()
  const [index, setIndex] = useState(0)
  const active = Math.min(index, maps.length - 1)
  return (
    <Stack gap="sm">
      <strong>Match file columns to fields</strong>
      {maps.length > 1 && (
        <Select
          label="Source collection"
          value={active}
          onChange={e => setIndex(Number(e.target.value))}
        >
          {maps.map((group, i) => (
            <option key={group.source} value={i}>
              {mask(group.source)} →{' '}
              {group.target === SKIP_COLLECTION
                ? 'Skip'
                : mask(group.target || 'Choose destination')}
              {group.fields.includes('?') ? ' (check mapping)' : ''}
            </option>
          ))}
        </Select>
      )}
      {maps.map((group, i) => {
        if (i !== active) return null
        const target = definition.collections.find(c => c.name === group.target)
        const from = source.package?.source?.collections.find(c => c.name === group.source)
        const update = (next: FieldMap) => change(maps.map((old, j) => (i === j ? next : old)))
        return (
          <Surface key={group.source} pad="sm" tone="base" gap="sm" border look="wrap-anywhere">
            {source.package && (
              <Stack as="label" gap="xs">
                <span>
                  Destination for <Masked text={group.source} />
                </span>
                <Select
                  named="outside"
                  value={group.target}
                  onChange={e =>
                    update(
                      e.target.value === SKIP_COLLECTION
                        ? { ...group, target: SKIP_COLLECTION, fields: [] }
                        : mapCollection(
                            source,
                            group.source,
                            group.columns,
                            definition.collections.find(c => c.name === e.target.value)
                          )
                    )
                  }
                >
                  <option disabled value="">
                    Choose a collection
                  </option>
                  {maps.length > 1 && <option value={SKIP_COLLECTION}>Skip this collection</option>}
                  {definition.collections.map(c => (
                    <option value={c.name} key={c.name}>
                      {mask(labelOf(c))} ({c.name})
                    </option>
                  ))}
                </Select>
              </Stack>
            )}
            {target && (
              <FieldGrid>
                {group.columns.map((column, k) => {
                  const field = from?.fields.find(f => f.name === column)
                  return (
                    <Stack as="label" key={column} gap="2xs" look="wrap-anywhere">
                      <Covered what="value">
                        <Masked text={column} />
                        {field && ' · ' + field.type}
                      </Covered>
                      <Select
                        named="outside"
                        value={group.fields[k]}
                        onChange={e =>
                          update({
                            ...group,
                            fields: group.fields.map((old, n) => (k === n ? e.target.value : old)),
                          })
                        }
                      >
                        <option value="?" disabled>
                          Choose a field
                        </option>
                        <option value="">Skip this column</option>
                        {target.fields.map(f => (
                          <option key={f.name} value={f.name}>
                            {mask(labelOf(f))} ({f.name} · {f.type})
                          </option>
                        ))}
                      </Select>
                    </Stack>
                  )
                })}
              </FieldGrid>
            )}
          </Surface>
        )
      })}
    </Stack>
  )
}

export function FormerMembers({ entries, save }: { entries: FormerMember[]; save: () => void }) {
  const [index, setIndex] = useState(0)
  const i = Math.min(index, entries.length - 1)
  const item = entries[i]
  if (!item) return null
  return (
    <Surface pad="sm" gap="sm" tone="base" border look="wrap-anywhere">
      <strong>Former members · {entries.length} references</strong>
      <p>
        These labels come from the file. They do not identify verified accounts. The local report
        contains the original labels and row locations.
      </p>
      <Covered what="value" as="p" role="status">
        Row {item.row} · <Masked text={item.collection + '.' + item.field} /> · Former member —{' '}
        <bdi>
          <Masked text={item.label} />
        </bdi>
        {item.keptAsText ? ' (copied as text)' : ' (local report only)'}
      </Covered>
      {entries.length > 1 && (
        <Row gap="xs" wrap>
          <Button disabled={i === 0} onClick={() => setIndex(i - 1)}>
            Previous reference
          </Button>
          <span>
            {i + 1} of {entries.length}
          </span>
          <Button disabled={i === entries.length - 1} onClick={() => setIndex(i + 1)}>
            Next reference
          </Button>
        </Row>
      )}
      <Button variant="tonal" onClick={save}>
        Save former-member report
      </Button>
    </Surface>
  )
}

export function TransferReview({
  plan,
  address,
  linkSelf,
  setLink,
  acknowledged,
  acknowledge,
  disabled,
}: {
  plan: MigrationPlan
  address?: string
  linkSelf: boolean
  setLink: (value: boolean) => void
  acknowledged: boolean
  acknowledge: (value: boolean) => void
  disabled: boolean
}) {
  return (
    <Stack gap="sm" as="fieldset" disabled={disabled} place="min-w-0">
      <legend className="font-medium">Destination access and transfer changes</legend>
      {plan.audiences.map(c => (
        <Stack key={c.name} gap="xs" look="wrap-anywhere">
          <span>
            <Masked text={c.name} /> · Read rule{' '}
            <code>
              <Masked text={c.see} />
            </code>
          </span>
          {c.masks?.map((m, i) => (
            <span key={i}>
              Field rule for <Masked text={m.fields === '*' ? 'all fields' : m.fields.join(', ')} />{' '}
              ·{' '}
              <code>
                <Masked text={m.rule} />
              </code>
            </span>
          ))}
        </Stack>
      ))}
      {address && !!plan.matches && (
        <CheckRow
          label={
            <span>
              Link {plan.matches} matching member references to my signed-in account{' '}
              <Covered what="value">
                <Masked text={address} />
              </Covered>
            </span>
          }
          checked={linkSelf}
          onChange={setLink}
          line="Only the complete address can match. The source file cannot prove a person’s identity."
        />
      )}
      {!!plan.losses.length && (
        <Stack as="ul" gap="xs" text="sm">
          {plan.losses.map(line => (
            <li key={line} className="wrap-anywhere">
              <Masked text={line} />
            </li>
          ))}
        </Stack>
      )}
      {!!plan.blocked.length && (
        <Stack as="ul" gap="xs" role="alert" look="text-error wrap-anywhere">
          {plan.blocked.map(line => (
            <li key={line}>
              <Masked text={line} />
            </li>
          ))}
        </Stack>
      )}
      {!!plan.losses.length && !plan.blocked.length && (
        <CheckRow
          label="I reviewed the destination access and what will change or be left out"
          checked={acknowledged}
          onChange={acknowledge}
        />
      )}
    </Stack>
  )
}
