'use client'

import { useId, useState, type ReactNode } from 'react'
import type { InboxEntry } from '../../lib/inbox'
import { useAccount } from '../../lib/client/react'
import { useWatch } from '../../lib/place/react'
import { inboxActions } from '../../lib/plugins/inbox'
import type { Letter } from '../../lib/inbox/mailbox'
import { ArrowDown, ArrowUp, ChevronDown, ChevronUp, Plus, X } from 'lucide-react'
import {
  ACTIONS,
  FIELDS,
  LIMITS,
  choicesOf,
  exampleRule,
  isJob,
  withValue,
  type ActionName,
  type Condition,
  type Field,
  type Program,
  type RuleAction,
} from '../../lib/inbox/program'
import { Button, CheckRow, Chip, IconButton, ListRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { NameArea, NameInput } from '../name'
import { Chips, fieldCls } from '../ui'
import { Hint, LocalText, SenderOption } from './shared'

const replace = <T,>(list: T[], i: number, value: T) => list.map((v, at) => (i === at ? value : v))
const without = <T,>(list: T[], i: number) => list.filter((_, at) => at !== i)
export function move<T>(list: T[], i: number, delta: -1 | 1) {
  if (i < 0 || i >= list.length || i + delta < 0 || i + delta >= list.length) return list
  const next = list.slice()
  next[i + delta] = list[i]
  next[i] = list[i + delta]
  return next
}

function Choice<K extends string>({
  value,
  names,
  change,
}: {
  value: K
  names: Readonly<Record<K, string>>
  change(key: K): void
}) {
  const [open, setOpen] = useState(false)
  const id = useId()
  return (
    <Stack gap="2xs" place="flex-1 min-w-0">
      <ListRow
        label={names[value]}
        variant="card"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        trailing={open ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
        onClick={() => setOpen(!open)}
      />
      {open && (
        <Stack gap="none" id={id}>
          {(Object.keys(names) as K[]).map(k => (
            <ListRow
              key={k}
              label={names[k]}
              current={value === k}
              onClick={() => {
                change(k)
                setOpen(false)
              }}
            />
          ))}
        </Stack>
      )}
    </Stack>
  )
}

const pretty = (value: string) => value.replaceAll('_', ' ').replace(/^./, c => c.toUpperCase())
const help: Partial<Record<Field, string>> = {
  username: 'Use the hosted username without @.',
  sender:
    'Matches the account or contact name. Server profiles can differ and names can be shared.',
  text: 'Matches any phrase in the visible preview. Spoilers stay hidden.',
  starts: 'Matches a phrase at the start of the visible preview.',
  server: 'Use the server’s display name.',
  channel: 'Use the channel name without #.',
}

function PeerValues({
  letters,
  values,
  change,
}: {
  letters: Letter[]
  values: string[]
  change(values: string[]): void
}) {
  const options = new Map<string, InboxEntry>()
  for (const l of letters)
    if (l.facts && l.entry.peerSender) options.set(l.entry.peerSender, l.entry)
  const selected = values.filter(Boolean)
  const ids = new Set([...selected, ...options.keys()])
  return (
    <Stack gap="xs">
      <Hint>
        Select senders from loaded notifications. Each choice applies to the P2P identity that
        received it, even if a name changes.
      </Hint>
      {[...ids].map(id => {
        const entry = options.get(id)
        const on = selected.includes(id)
        return (
          <CheckRow
            key={id}
            label={entry ? <SenderOption entry={entry} /> : 'Saved sender outside this list'}
            checked={on}
            disabled={!on && selected.length >= LIMITS.values}
            onChange={checked =>
              change(checked ? [...selected, id] : selected.filter(v => v !== id))
            }
          />
        )
      })}
      {!ids.size && <Hint>No P2P senders are loaded on this tab.</Hint>}
    </Stack>
  )
}

function Values({
  condition,
  change,
  letters,
}: {
  letters: Letter[]
  condition: Condition
  change(values: string[]): void
}) {
  const { field, values } = condition
  if (field === 'peer') return <PeerValues letters={letters} values={values} change={change} />
  const choices = choicesOf(field)
  if (choices)
    return (
      <Row gap="xs" wrap role="group" aria-label={FIELDS[field]}>
        {choices.map(v => {
          const on = values.includes(v)
          return (
            <Chip
              key={v}
              on={on}
              onClick={() => change(on ? values.filter(x => x !== v) : [...values, v])}
            >
              {v === 'peer' ? 'P2P' : v === 'dm' ? 'DM' : pretty(v)}
            </Chip>
          )
        })}
      </Row>
    )
  return (
    <Stack gap="xs">
      {values.map((value, i) => (
        <Row gap="xs" key={i}>
          <NameInput
            spellCheck={false}
            autoCapitalize="off"
            className={fieldCls}
            value={value}
            maxLength={LIMITS.value}
            autoComplete="off"
            aria-label={FIELDS[field] + ' ' + (i + 1)}
            onChange={e => change(replace(values, i, e.target.value))}
          />
          {values.length > 1 && (
            <IconButton
              label="Remove value"
              icon={X}
              size="sm"
              onClick={() => change(without(values, i))}
            />
          )}
        </Row>
      ))}
      <Button
        place="self-start"
        icon={Plus}
        disabled={values.length >= LIMITS.values}
        onClick={() => change([...values, ''])}
      >
        Another value
      </Button>
      {help[field] && <Hint>{help[field]}</Hint>}
    </Stack>
  )
}

const notes: Partial<Record<ActionName, string>> = {
  file: 'Enter a folder name. The folder appears when you save.',
  queue: 'A task with this name waits in the queue once, even if more notifications match.',
  send: 'Only this fixed text can be sent, in the original conversation or thread. Leave out mentions, commands, links and invitation codes.',
  webhook:
    'Give the webhook a lowercase name. Enter its HTTPS address when reviewing an action. Only a match signal leaves the app.',
  plugin:
    'Use an installed action ID such as calendar.remind. Each match needs approval. The plugin receives only a match signal.',
  stop: 'Later rules will skip this notification.',
  spam: 'Hides the preview and prevents queued actions. Find the notification in Spam or All.',
  keep: 'Returns matches to the inbox. Suspicious messages still cannot trigger actions.',
}
const actionFields: Partial<Record<ActionName, string>> = {
  file: 'Folder name',
  queue: 'Task name',
  send: 'Message',
  webhook: 'Webhook name',
  plugin: 'Plugin action ID',
}

function PluginOptions({ selected, choose }: { selected: string; choose(id: string): void }) {
  const account = useAccount()
  const actions = useWatch(() => inboxActions(account), [account])
  return (
    <Stack gap="xs">
      {actions.map(action => (
        <ListRow
          key={action.id}
          label={<LocalText>{action.label}</LocalText>}
          description={<LocalText>{action.id}</LocalText>}
          current={selected === action.id}
          onClick={() => choose(action.id)}
        />
      ))}
      {!actions.length ? (
        <Hint>No plugin actions are available to this account.</Hint>
      ) : (
        selected &&
        !actions.some(a => a.id === selected) && (
          <Hint>This action is unavailable. Matches will skip it until the plugin offers it.</Hint>
        )
      )}
    </Stack>
  )
}

function ActionValue({ action, change }: { action: RuleAction; change(action: RuleAction): void }) {
  const { kind } = action
  return (
    <>
      {withValue(kind) && (
        <Stack as="label" gap="xs">
          <span className="text-sm">{actionFields[kind]}</span>
          <NameInput
            spellCheck={false}
            autoCapitalize="off"
            className={fieldCls}
            value={action.value}
            autoComplete="off"
            maxLength={
              kind === 'send' ? LIMITS.message : kind === 'file' ? LIMITS.folder : LIMITS.value
            }
            onChange={e => change({ ...action, value: e.target.value })}
          />
        </Stack>
      )}
      {kind === 'plugin' && (
        <PluginOptions selected={action.value} choose={value => change({ ...action, value })} />
      )}
      {notes[kind] && <Hint>{notes[kind]}</Hint>}
      {isJob(action) && kind !== 'queue' && (
        <CheckRow
          label="Keep one pending match"
          checked={!!action.once}
          line="Ignore further matches of this type from the same sender in this conversation while one is waiting."
          onChange={once =>
            change(once ? { ...action, once: true } : { kind: action.kind, value: action.value })
          }
        />
      )}
    </>
  )
}

function Part({
  children,
  remove,
  controls,
}: {
  children: ReactNode
  remove?: () => void
  controls: ReactNode
}) {
  return (
    <Surface pad="md" gap="sm" tone="base" radius="lg">
      <Row align="start" gap="xs">
        {controls}
        {remove && <IconButton label="Remove row" icon={X} size="sm" onClick={remove} />}
      </Row>
      {children}
    </Surface>
  )
}

export function ListEditor({
  program,
  change,
  letters = [],
}: {
  letters?: Letter[]
  program: Program
  change(program: Program): void
}) {
  const { conditions, actions } = program
  const setConditions = (next: Condition[]) => change({ ...program, conditions: next })
  const setActions = (next: RuleAction[]) => change({ ...program, actions: next })
  return (
    <Stack gap="md">
      <Chips<Program['match']>
        label="Match conditions"
        value={program.match}
        options={[
          { value: 'all', label: 'Match all' },
          { value: 'any', label: 'Match any' },
        ]}
        onChange={match => change({ ...program, match })}
      />
      <Hint>Each condition accepts any value in its list. Matching ignores case.</Hint>
      {conditions.map((c, i) => {
        const update = (item: Condition) => setConditions(replace(conditions, i, item))
        return (
          <Part
            key={i}
            remove={
              conditions.length === 1 ? undefined : () => setConditions(without(conditions, i))
            }
            controls={
              <Choice<Field>
                names={FIELDS}
                value={c.field}
                change={field => {
                  if (field !== c.field)
                    update({ ...c, field, values: [choicesOf(field)?.[0] ?? ''] })
                }}
              />
            }
          >
            <Values condition={c} letters={letters} change={values => update({ ...c, values })} />
            <CheckRow
              label="Exclude matches"
              checked={c.not}
              onChange={not => update({ ...c, not })}
            />
          </Part>
        )
      })}
      <Button
        icon={Plus}
        place="self-start"
        disabled={conditions.length >= LIMITS.conditions}
        onClick={() => setConditions([...conditions, { field: 'text', values: [''], not: false }])}
      >
        Add condition
      </Button>
      <h3 className="font-medium">Then</h3>
      {actions.map((a, i) => {
        const update = (item: RuleAction) => setActions(replace(actions, i, item))
        return (
          <Part
            key={i}
            remove={actions.length === 1 ? undefined : () => setActions(without(actions, i))}
            controls={
              <Choice<ActionName>
                names={ACTIONS}
                value={a.kind}
                change={kind => {
                  if (kind !== a.kind) update({ kind, value: '' })
                }}
              />
            }
          >
            <ActionValue action={a} change={update} />
            {actions.length > 1 && (
              <Row gap="xs" justify="end">
                <IconButton
                  icon={ArrowUp}
                  label="Move action up"
                  disabled={!i}
                  size="sm"
                  onClick={() => setActions(move(actions, i, -1))}
                />
                <IconButton
                  icon={ArrowDown}
                  label="Move action down"
                  disabled={i + 1 === actions.length}
                  size="sm"
                  onClick={() => setActions(move(actions, i, 1))}
                />
              </Row>
            )}
          </Part>
        )
      })}
      <Button
        icon={Plus}
        place="self-start"
        disabled={actions.length >= LIMITS.actions}
        onClick={() => setActions([...actions, { kind: 'file', value: '' }])}
      >
        Add action
      </Button>
    </Stack>
  )
}

export function CodeEditor({
  code,
  change,
  invalid,
}: {
  code: string
  change(code: string): void
  invalid: boolean
}) {
  return (
    <Stack gap="md">
      <Stack as="label" gap="xs">
        <span className="text-sm font-medium">Rule code</span>
        <NameArea
          className={fieldCls + ' resize-y font-mono'}
          rows={10}
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          maxLength={LIMITS.script}
          value={code}
          aria-invalid={invalid}
          onChange={e => change(e.target.value)}
        />
      </Stack>
      <details>
        <summary className="cursor-pointer text-sm font-medium text-primary">
          Language and example
        </summary>
        <Stack gap="sm">
          <Hint>
            Start with all or any. Put each condition on a new line. List values with spaces and
            double-quote phrases. Start a condition with not to exclude matches.
          </Hint>
          <Surface
            as="pre"
            pad="md"
            tone="base"
            radius="md"
            look="whitespace-pre-wrap break-words text-sm"
          >
            {exampleRule}
          </Surface>
          {(Object.keys(FIELDS) as Field[]).map(field => (
            <Hint key={field}>
              <code>{field}</code> · {choicesOf(field)?.join(', ') ?? FIELDS[field]}
            </Hint>
          ))}
          <Hint>
            Use Lists to choose specific P2P senders. In code, <code>peer</code> uses an opaque
            local identifier for each choice.
          </Hint>
          <Hint>Write then followed by one action per line. Actions run from top to bottom.</Hint>
          {(Object.keys(ACTIONS) as ActionName[]).map(kind => (
            <Hint key={kind}>
              <code>
                {kind}
                {withValue(kind) ? ' "value"' : ''}
              </code>{' '}
              · {ACTIONS[kind]}
            </Hint>
          ))}
          <Hint>
            Write <code>once send "On it."</code> to keep one pending match from a sender in a
            conversation. You can also use <code>once</code> with webhook and plugin.
          </Hint>
          <Hint>
            Use literal text. This language cannot run JavaScript, import data or insert message
            variables. Use a name for webhooks and a namespaced ID for plugins.
          </Hint>
        </Stack>
      </details>
    </Stack>
  )
}

export const needsReview = (p: Program) => p.actions.some(a => isJob(a) && a.kind !== 'queue')
