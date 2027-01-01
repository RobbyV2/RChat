'use client'

import { useId, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { refusalOf } from '../../lib/api_errors'
import type { AppClient, AppRecord, Field, InstalledApp } from '../../lib/apps/installed'
import { displayValue, labelOf, recordDate, valueOf } from '../../lib/apps/records'
import { draftInput, type Draft } from '../../lib/apps/records_form'
import { handleName } from '../../lib/names'
import { obj, str } from '../../lib/schema'
import { useMask } from '../../lib/store'
import { CheckRow, Select, TextArea, TextField } from '../controls'
import { Covered } from '../covered'
import { Stack, Surface } from '../layout'
import { MessageLink } from '../markdown_message'
import { Name } from '../name'
import { ErrorNotice } from '../notices'
import { FieldError, Masked } from '../ui'
import { OfficeField } from './office'
import { FieldGrid } from './view_layout'

export interface RecordContext {
  app: InstalledApp
  client: AppClient
  record?: AppRecord
  onSaved?: () => void
}

// A local form preview has the same controls and validation, without an
// installation or a client that could read or write server data.
type FieldContext =
  | RecordContext
  | {
      app: Pick<InstalledApp, 'definition'>
      client?: never
      record?: never
      onSaved?: never
    }

export const creationFields = (fields: Field[], shown?: string[]) =>
  fields.filter(f => !shown?.length || shown.includes(f.name) || f.required)

// Keep documents, multi-line values and the native date picker at full width.
export const recordFieldPlace = (field: Field) =>
  field.multiple || ['doc', 'markdown', 'list', 'object', 'time'].includes(field.type)
    ? 'col-span-full'
    : undefined

export function useRecordDraft(initial: Draft = {}) {
  const [draft, setDraft] = useState(initial)
  const [errors, setErrors] = useState<Record<string, string>>({})
  return {
    draft,
    errors,
    setErrors,
    reset() {
      setDraft({})
      setErrors({})
    },
    change(name: string, input: unknown) {
      setDraft(old => ({ ...old, [name]: input }))
      setErrors(old => ({ ...old, [name]: '' }))
    },
  }
}

export function RecordInputs({
  fields,
  context,
  form,
  onChange,
}: {
  fields: Field[]
  context: FieldContext
  form: ReturnType<typeof useRecordDraft>
  onChange?: () => void
}) {
  if (!fields.length) return null
  return (
    <FieldGrid align="start">
      {fields.map(field => {
        const { name } = field
        const value = context.record ? valueOf(context.record, field) : field.default
        return (
          <RecordField
            key={name}
            field={field}
            context={context}
            input={Object.hasOwn(form.draft, name) ? form.draft[name] : draftInput(field, value)}
            onChange={input => {
              form.change(name, input)
              onChange?.()
            }}
            error={form.errors[name]}
          />
        )
      })}
    </FieldGrid>
  )
}

// The shared notice intentionally contains only the server's own words. The app's
// optional message is separate and must always be attributed by the host.
const appWords = obj({ refusal: obj({ reason: obj({ text: str() }) }) })

export function RecordError({ error, app }: { error: unknown; app: InstalledApp }) {
  if (!error) return null
  const why = refusalOf(error)
  const message = appWords.parse(error)
  if (why.kind === 'app' || why.kind === 'off_app' || (why.kind === 'conflict' && message.ok))
    return (
      <Surface pad="md" gap="xs" role="alert" tone="highest" text="sm" look="wrap-anywhere">
        <strong>
          From <Masked text={app.definition.name} />
        </strong>
        <Masked text={message.ok ? message.value.refusal.reason.text : why.message} />
      </Surface>
    )
  return <ErrorNotice refusal={why} />
}

export const Author = ({ author }: { author: string }) =>
  author ? <Name of={handleName(author)} /> : <>Anonymous</>

function Markdown({ text }: { text: string }) {
  const mask = useMask()
  if (text.length > 65536 || /^(?:\s*>){64}/m.test(text)) return <Masked text={text} />
  // Use the chat link policy, but no remote images or other embedded content.
  return (
    <div className="min-w-0 overflow-x-auto wrap-anywhere">
      <ReactMarkdown
        skipHtml
        remarkPlugins={[remarkGfm]}
        components={{
          a: ({ href, children }) =>
            href ? <MessageLink href={href}>{children}</MessageLink> : <>{children}</>,
          img: ({ alt }) => <>{alt}</>,
          ul: ({ children }) => <ul className="md-list list-disc">{children}</ul>,
          ol: ({ children }) => <ol className="md-list list-decimal">{children}</ol>,
          p: ({ children }) => <p className="md-p">{children}</p>,
        }}
      >
        {mask(text)}
      </ReactMarkdown>
    </div>
  )
}

export function FieldValue({
  field,
  value,
  detail,
}: {
  field: Field
  value: unknown
  detail?: RecordContext
}) {
  if (value == null) return <>—</>
  if (field.type === 'user' && typeof value === 'string') return <Author author={value} />
  if (field.type === 'time') {
    const date = recordDate(value)
    return date ? <time dateTime={date.toISOString()}>{date.toLocaleString()}</time> : <>—</>
  }
  if (detail && field.type === 'doc')
    return (
      <OfficeField
        field={field}
        value={value}
        appId={detail.app.id}
        client={detail.client}
        record={detail.record}
        onSaved={detail.onSaved}
      />
    )
  if (detail && field.type === 'markdown' && typeof value === 'string')
    return <Markdown text={value} />
  const text = displayValue(field, value)
  return (
    <Covered
      what="value"
      on={field.type === 'list' || field.type === 'object'}
      look="whitespace-pre-wrap wrap-anywhere"
    >
      <Masked text={detail || text.length < 160 ? text : text.slice(0, 159) + '…'} />
    </Covered>
  )
}

export function RecordField({
  context,
  field,
  input,
  error,
  onChange,
}: {
  context: FieldContext
  field: Field
  input: unknown
  error?: string
  onChange: (next: unknown) => void
}) {
  const id = useId()
  const mask = useMask()
  const description = error ? id + '-error' : undefined
  const props = {
    id,
    named: 'outside' as const,
    required: field.required,
    wrong: !!error,
    'aria-describedby': description,
    value: String(input ?? ''),
  }
  const label = (
    <>
      <Masked text={labelOf(field)} />
      {field.required && ' (required)'}
    </>
  )
  function control() {
    switch (field.type) {
      case 'doc':
        return (
          <OfficeField
            field={field}
            value={input}
            onChange={onChange}
            appId={context.client && context.app.id}
            client={context.client}
            record={context.record}
            onSaved={context.onSaved}
          />
        )
      case 'bool':
        return (
          <Select {...props} fill onChange={e => onChange(e.target.value)}>
            <option value="">Choose an answer</option>
            <option value="true">Yes</option>
            <option value="false">No</option>
          </Select>
        )
      case 'choice':
      case 'role': {
        const options =
          field.type === 'role'
            ? (context.app.definition.roles?.map(role => [role.name, role.label]) ?? [])
            : (field.choices?.map(choice => [choice, choice]) ?? [])
        if (field.multiple) {
          const selected = Array.isArray(input) ? input : []
          return options.map(([value, text]) => (
            <CheckRow
              key={value}
              checked={selected.includes(value)}
              label={<Masked text={text} />}
              onChange={on =>
                onChange(on ? [...selected, value] : selected.filter(v => v !== value))
              }
              aria-describedby={description}
            />
          ))
        }
        return (
          <Select {...props} fill onChange={e => onChange(e.target.value)}>
            <option value="">Choose an option</option>
            {options.map(([value, text]) => (
              <option key={value} value={value}>
                {mask(text)}
              </option>
            ))}
          </Select>
        )
      }
      case 'object':
      case 'list':
      case 'markdown':
        return (
          <TextArea
            {...props}
            rows={5}
            mono={field.type !== 'markdown'}
            placeholder={
              field.type === 'list'
                ? 'JSON array'
                : field.type === 'object'
                  ? 'JSON object'
                  : 'Markdown'
            }
            onChange={e => onChange(e.target.value)}
          />
        )
      case 'file':
        return <p>File uploads are unavailable here.</p>
      default:
        return (
          <TextField
            {...props}
            type={
              field.type === 'time' ? 'datetime-local' : field.type === 'number' ? 'number' : 'text'
            }
            step={field.type === 'time' ? 0.001 : field.type === 'number' ? 'any' : undefined}
            min={field.type === 'number' ? field.min : undefined}
            max={field.type === 'number' ? field.max : undefined}
            placeholder={
              field.type === 'ref' ? 'Record ID' : field.type === 'user' ? 'Username' : undefined
            }
            onChange={e => onChange(e.target.value)}
          />
        )
    }
  }
  const grouped = field.type === 'doc' || field.multiple || field.type === 'file'
  return (
    <Stack
      as={grouped ? 'fieldset' : 'div'}
      gap="xs"
      aria-describedby={description}
      place={recordFieldPlace(field)}
      look="wrap-anywhere"
    >
      {grouped ? <legend>{label}</legend> : <label htmlFor={id}>{label}</label>}
      {control()}
      <FieldError id={description} message={error ?? null} />
    </Stack>
  )
}
