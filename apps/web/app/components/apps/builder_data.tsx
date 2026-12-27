import { docKinds, fieldTypes, searchableFields } from '../../lib/apps/builder'
import type { Collection, Field } from '../../lib/apps/installed'
import { notAName } from '../../lib/label'
import { Button, CheckRow, Select, TextArea, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'

export type ChangeCollection = (next: Collection, renamed?: { from: string; to: string }) => void

function DefaultValue({
  field,
  locked,
  patch,
}: {
  field: Field
  locked: boolean
  patch: (change: Partial<Field>) => void
}) {
  if (field.type === 'bool' || field.type === 'choice')
    return (
      <Select
        label="Default value"
        disabled={locked}
        value={String(field.default ?? '')}
        onChange={e => {
          const v = e.target.value
          patch({ default: v === '' ? undefined : field.type === 'bool' ? v === 'true' : v })
        }}
      >
        <option value="">No default</option>
        {field.type === 'bool' ? (
          <>
            <option value="true">Yes</option>
            <option value="false">No</option>
          </>
        ) : (
          field.choices?.map((v, i) => (
            <option key={i} value={v}>
              {v}
            </option>
          ))
        )}
      </Select>
    )
  return (
    <TextField
      label="Default value"
      type={field.type === 'number' ? 'number' : 'text'}
      disabled={locked}
      value={String(field.default ?? '')}
      onChange={e => {
        const v = e.target.value
        patch({ default: !v ? undefined : field.type === 'number' ? Number(v) : v })
      }}
    />
  )
}

function FieldEditor({
  field,
  change,
  locked,
  remove,
  collections,
}: {
  collections: Collection[]
  field: Field
  change: (f: Field) => void
  locked: boolean
  remove?: () => void
}) {
  const patch = (values: Partial<Field>) => change({ ...field, ...values })
  return (
    <Surface as="fieldset" pad="md" gap="sm" tone="low" radius="lg" border place="min-w-0">
      <legend className="font-medium wrap-anywhere">
        <Masked text={field.label || field.name || 'New field'} />
      </legend>
      <Grid cols={{ base: 1, sm: 2 }} gap="sm">
        <TextField
          label="Field name"
          value={field.name}
          disabled={locked}
          maxLength={40}
          onChange={e => patch({ name: e.target.value })}
        />
        <TextField
          label="Field label"
          value={field.label ?? ''}
          onChange={e => patch({ label: e.target.value || undefined })}
        />
        <Select
          label="Field type"
          value={field.type}
          disabled={locked}
          onChange={e => {
            const type = e.target.value
            const { name, label, required } = field
            change({
              name,
              type,
              label,
              required,
              ...(type === 'choice' && { choices: ['First', 'Second'] }),
              ...(type === 'doc' && { doc: { kind: 'text' } }),
              ...(type === 'ref' && { ref: collections[0].name }),
            })
          }}
        >
          {!fieldTypes.includes(field.type) && (
            <option value={field.type}>{field.type} (edit in JSON)</option>
          )}
          {fieldTypes.map(type => (
            <option key={type}>{type}</option>
          ))}
        </Select>
        <CheckRow
          label="Required"
          checked={!!field.required}
          onChange={required => patch({ required })}
        />
        {field.type === 'ref' && (
          <Select
            label="Referenced collection"
            value={Array.isArray(field.ref) ? '' : field.ref}
            disabled={locked}
            onChange={e => patch({ ref: e.target.value })}
          >
            {Array.isArray(field.ref) && (
              <option value="" disabled>
                Multiple collections (edit in JSON)
              </option>
            )}
            {collections.map((c, i) => (
              <option key={i} value={c.name}>
                {c.label || c.name}
              </option>
            ))}
          </Select>
        )}
        {field.type === 'doc' && (
          <Select
            label="Document kind"
            disabled={locked}
            value={field.doc?.kind ?? 'text'}
            onChange={e => patch({ doc: { ...field.doc, kind: e.target.value } })}
          >
            {docKinds.map(kind => (
              <option key={kind}>{kind}</option>
            ))}
          </Select>
        )}
        {field.type === 'number' && (
          <TextField
            label="Minimum"
            type="number"
            step="any"
            value={field.min ?? ''}
            onChange={e => patch({ min: e.target.value ? Number(e.target.value) : undefined })}
          />
        )}
        {['number', 'text', 'markdown'].includes(field.type) && (
          <TextField
            label={field.type === 'number' ? 'Maximum' : 'Character limit'}
            type="number"
            step={field.type === 'number' ? 'any' : 1}
            value={field.max ?? ''}
            onChange={e => patch({ max: e.target.value ? Number(e.target.value) : undefined })}
          />
        )}
        {field.type === 'choice' && (
          <>
            <TextArea
              label="Choices, one per line"
              rows={3}
              value={field.choices?.join('\n') ?? ''}
              onChange={e => patch({ choices: e.target.value.split('\n') })}
            />
            <CheckRow
              label="Allow multiple choices"
              checked={!!field.multiple}
              disabled={locked}
              onChange={multiple => patch({ multiple, default: undefined })}
            />
          </>
        )}
        {!field.multiple &&
          ['bool', 'text', 'markdown', 'number', 'choice'].includes(field.type) && (
            <DefaultValue field={field} locked={locked} patch={patch} />
          )}
      </Grid>
      {remove && (
        <Button label={notAName('Remove field ' + field.name)} variant="danger" onClick={remove}>
          Remove field
        </Button>
      )}
    </Surface>
  )
}

export function CollectionEditor({
  collection: c,
  collections,
  original,
  change,
  remove,
}: {
  collections: Collection[]
  collection: Collection
  original?: Collection
  change: ChangeCollection
  remove?: () => void
}) {
  const addField = () => {
    let n = c.fields.length + 1
    while (c.fields.some(f => f.name === 'field_' + n)) n++
    change({ ...c, fields: [...c.fields, { name: 'field_' + n, type: 'text' }] })
  }
  return (
    <Stack gap="md">
      <Grid cols={{ base: 1, sm: 2 }} gap="sm">
        <TextField
          label="Collection name"
          value={c.name}
          maxLength={40}
          disabled={!!original}
          onChange={e => change({ ...c, name: e.target.value })}
        />
        <TextField
          label="Collection label"
          value={c.label ?? ''}
          onChange={e => change({ ...c, label: e.target.value || undefined })}
        />
      </Grid>
      <p className="text-sm text-on-surface-variant">
        Use lowercase letters, digits and underscores for names. Labels can include spaces.
      </p>
      {c.fields.map((field, i) => {
        const locked =
          !!original?.fields.some(f => f.name === field.name) &&
          c.fields.findIndex(f => f.name === field.name) === i
        return (
          <FieldEditor
            key={i}
            field={field}
            locked={locked}
            collections={collections}
            change={next =>
              change(
                { ...c, fields: c.fields.map((f, j) => (i === j ? next : f)) },
                field.name === next.name ? undefined : { from: field.name, to: next.name }
              )
            }
            remove={
              !locked && c.fields.length > 1
                ? () => change({ ...c, fields: c.fields.filter((_, j) => j !== i) })
                : undefined
            }
          />
        )
      })}
      <details>
        <summary className="cursor-pointer font-medium">Search fields and indexes</summary>
        <Stack gap="sm">
          <CheckRow
            label="Search all unmasked text fields"
            checked={c.search === undefined}
            onChange={all => change({ ...c, search: all ? undefined : [] })}
          />
          {c.search &&
            searchableFields(c).map(f => (
              <CheckRow
                key={f.name}
                label={f.name}
                checked={c.search?.includes(f.name) ?? false}
                onChange={add =>
                  change({
                    ...c,
                    search: add
                      ? [...(c.search ?? []), f.name]
                      : c.search?.filter(k => k !== f.name),
                  })
                }
              />
            ))}
          {c.indexes?.map((index, i) => {
            const patch = (values: Partial<typeof index>) =>
              change({
                ...c,
                indexes: c.indexes?.map((x, j) => (j === i ? { ...x, ...values } : x)),
              })
            const locked =
              original?.indexes?.some(x => x.name === index.name) &&
              c.indexes?.findIndex(x => x.name === index.name) === i
            return (
              <Surface pad="md" gap="sm" key={i}>
                <TextField
                  label="Index name"
                  disabled={locked}
                  value={index.name}
                  onChange={e => patch({ name: e.target.value })}
                />
                <TextField
                  label="Index keys, separated by commas"
                  disabled={locked}
                  value={index.keys.join(',')}
                  onChange={e => patch({ keys: e.target.value.split(',').map(k => k.trim()) })}
                />
                <CheckRow
                  label="Require unique values"
                  disabled={locked}
                  checked={!!index.unique}
                  onChange={unique => patch({ unique })}
                />
                {!locked && (
                  <Button
                    variant="danger"
                    onClick={() => change({ ...c, indexes: c.indexes?.filter((_, j) => j !== i) })}
                  >
                    Remove index
                  </Button>
                )}
              </Surface>
            )
          })}
          {original ? (
            <p>Indexes can only be added to new collections.</p>
          ) : (
            <Button
              disabled={(c.indexes?.length ?? 0) >= 16}
              onClick={() =>
                change({
                  ...c,
                  indexes: [
                    ...(c.indexes ?? []),
                    { name: 'index_' + ((c.indexes?.length ?? 0) + 1), keys: ['created'] },
                  ],
                })
              }
            >
              Add index
            </Button>
          )}
        </Stack>
      </details>
      <Row wrap gap="sm" justify="between">
        <Button variant="tonal" size="md" disabled={c.fields.length >= 128} onClick={addField}>
          Add field
        </Button>
        {remove && (
          <Button variant="danger" onClick={remove}>
            Remove collection
          </Button>
        )}
      </Row>
    </Stack>
  )
}
