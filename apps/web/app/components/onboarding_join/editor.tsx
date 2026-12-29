import { useState, type ReactNode } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import type { OnboardingConfig } from '../../lib/automation_source'
import type { OnboardingAt } from '../../lib/place/onboarding'
import { Button, CheckRow, IconButton, Select, TextArea, TextField } from '../controls'
import { Inset, Stack, Row } from '../layout'
import { Masked, sectionCls } from '../ui'

type Welcome = NonNullable<OnboardingConfig['welcome']>
type Todo = NonNullable<Welcome['todos']>[number]
type Channel = NonNullable<OnboardingConfig['default_channels']>[number]
type Source = Pick<OnboardingAt, 'textChannels' | 'wireId'>

// Let the two fields stack on a narrow panel while Remove stays beside the first field.
export function EditorRow({
  label,
  disabled,
  remove,
  children,
}: {
  label: 'Remove answer' | 'Remove task' | 'Remove recommendation'
  disabled: boolean
  remove: () => void
  children: ReactNode
}) {
  return (
    <Row gap="sm" align="start">
      <Row gap="sm" wrap place="flex-1">
        {children}
      </Row>
      <IconButton icon={Trash2} label={label} disabled={disabled} onClick={remove} />
    </Row>
  )
}

// A short id for a new rule, question, choice or guide task, unique in its list.
export const freshId = (prefix: string, taken: { id?: string }[]) => {
  for (let n = taken.length + 1; ; n++) {
    const id = `${prefix}${n}`
    if (!taken.some(t => t.id === id)) return id
  }
}

// Only build the channel list when opened. A server can have hundreds of channels and up to
// 120 answers. Keep a deleted channel removable without displaying its id or old name.
export function ChannelPicks({
  at,
  picked = [],
  disabled,
  change,
  defaults = false,
}: {
  at: Source
  picked?: Channel[]
  disabled: boolean
  change: (ids: Channel[]) => void
  defaults?: boolean
}) {
  const [open, setOpen] = useState(false)
  const limit = defaults ? 50 : 10
  const channels = open
    ? new Map(at.textChannels().map(c => [c.id, c.name]))
    : new Map<string, string>()
  const ids = new Set(picked.map(String))
  return (
    <details open={open} onToggle={e => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer text-sm font-medium">
        {defaults ? 'Default channels' : 'Channels for this answer'} ({picked.length})
      </summary>
      {open && (
        <Stack gap="xs">
          <p className="text-xs text-on-surface-variant">
            {defaults
              ? 'Pick up to 50 channels to show new members. Leave this empty to show all visible channels.'
              : 'Show up to 10 more channels to members who pick this answer.'}
          </p>
          {[...new Set([...channels.keys(), ...ids])].map(id => (
            <CheckRow
              key={id}
              label={
                channels.has(id) ? <Masked text={'#' + channels.get(id)} /> : 'Unavailable channel'
              }
              checked={ids.has(id)}
              disabled={disabled || (ids.size >= limit && !ids.has(id))}
              onChange={on =>
                change(on ? [...picked, at.wireId(id)] : picked.filter(p => String(p) !== id))
              }
            />
          ))}
        </Stack>
      )}
    </details>
  )
}

export function GuideEditor({
  at,
  config,
  change,
  disabled,
}: {
  at: Source
  config: OnboardingConfig
  change: (patch: Partial<OnboardingConfig>) => void
  disabled: boolean
}) {
  const channels = at.textChannels()
  const first = channels.length ? at.wireId(channels[0].id) : undefined
  const welcome = config.welcome ?? {}
  const recommended = welcome.recommended ?? []
  const todos = welcome.todos ?? []
  const update = (patch: Partial<Welcome>) => change({ welcome: { ...welcome, ...patch } })
  const setTodo = (i: number, patch: Partial<Todo>) =>
    update({ todos: todos.map((t, j) => (i === j ? { ...t, ...patch } : t)) })
  const choose = (id: Channel | null | undefined, setChannel: (id: Channel) => void) => (
    <Select
      label="Channel"
      labelShown={false}
      basis={48}
      value={id ?? ''}
      disabled={disabled}
      onChange={e => setChannel(at.wireId(e.target.value))}
    >
      {!channels.some(c => c.id === String(id)) && (
        <option disabled value={id ?? ''}>
          Unavailable channel
        </option>
      )}
      {channels.map(c => (
        <option key={c.id} value={c.id}>
          #{c.name}
        </option>
      ))}
    </Select>
  )
  return (
    <Stack gap="xl" data-guide-editor>
      <ChannelPicks
        at={at}
        picked={config.default_channels}
        defaults
        disabled={disabled}
        change={default_channels => change({ default_channels })}
      />
      <Stack gap="sm">
        <p className={sectionCls}>Server guide</p>
        <TextArea
          label="Server description"
          rows={2}
          maxLength={300}
          value={welcome.description ?? ''}
          disabled={disabled}
          onChange={e => update({ description: e.target.value })}
        />
        <TextArea
          label="Welcome message"
          rows={3}
          maxLength={2000}
          value={welcome.message ?? ''}
          disabled={disabled}
          placeholder="What new members read once they are in"
          onChange={e => update({ message: e.target.value })}
        />
      </Stack>
      <Stack gap="sm">
        <p className={sectionCls}>Recommended channels</p>
        {recommended.map((rec, i) => {
          const set = (patch: Partial<typeof rec>) =>
            update({ recommended: recommended.map((r, j) => (i === j ? { ...r, ...patch } : r)) })
          return (
            <EditorRow
              key={i}
              label="Remove recommendation"
              disabled={disabled}
              remove={() => update({ recommended: recommended.filter((_, j) => i !== j) })}
            >
              {choose(rec.channel, channel => set({ channel }))}
              <TextField
                label="Recommendation"
                labelShown={false}
                basis={48}
                maxLength={100}
                placeholder="What members can find here"
                value={rec.text ?? ''}
                disabled={disabled}
                onChange={e => set({ text: e.target.value })}
              />
            </EditorRow>
          )
        })}
        <Row gap="sm">
          <Button
            icon={Plus}
            disabled={disabled || first === undefined || recommended.length >= 5}
            onClick={() => update({ recommended: [...recommended, { channel: first, text: '' }] })}
          >
            Recommend a channel
          </Button>
        </Row>
      </Stack>
      <Stack gap="sm">
        <p className={sectionCls}>Things to do</p>
        {todos.map((task, i) => (
          <Inset key={task.id} pad="sm" gap="sm" inset="ends">
            <EditorRow
              label="Remove task"
              disabled={disabled}
              remove={() => update({ todos: todos.filter((_, j) => j !== i) })}
            >
              <Select
                label="Task"
                labelShown={false}
                basis={48}
                value={task.kind ?? 'custom'}
                disabled={disabled}
                onChange={e => {
                  const kind = e.target.value as Todo['kind']
                  const needs = kind === 'read_channel' || kind === 'post_in'
                  setTodo(i, { kind, channel: needs ? (task.channel ?? first) : undefined })
                }}
              >
                <option value="custom">Check off manually</option>
                <option value="read_channel" disabled={first === undefined}>
                  Read a channel
                </option>
                <option value="post_in" disabled={first === undefined}>
                  Send a message
                </option>
                <option value="pick_roles">Pick roles</option>
              </Select>
              {(task.kind === 'read_channel' || task.kind === 'post_in') &&
                choose(task.channel, channel => setTodo(i, { channel }))}
            </EditorRow>
            <TextField
              label="Task description"
              labelShown={false}
              placeholder="What members should do"
              maxLength={100}
              disabled={disabled}
              value={task.text ?? ''}
              onChange={e => setTodo(i, { text: e.target.value })}
            />
          </Inset>
        ))}
        <Row gap="sm">
          <Button
            icon={Plus}
            disabled={disabled || todos.length >= 5}
            onClick={() =>
              update({ todos: [...todos, { id: freshId('t', todos), kind: 'custom', text: '' }] })
            }
          >
            Add task
          </Button>
        </Row>
      </Stack>
    </Stack>
  )
}
