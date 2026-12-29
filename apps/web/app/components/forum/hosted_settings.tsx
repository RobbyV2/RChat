'use client'

import { useState, useEffect } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import type { ForumConfig, ForumTag, Role } from '../../lib/api/gen'
import { useAccount, useStore } from '../../lib/client/react'
import { defaultForum, isPostType, FORUM_LIMIT, type ForumOptions } from '../../lib/forum/rules'
import { Button, CheckRow, ColorInput, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Grid, Row, Stack, Surface } from '../layout'
import { Dialog, FieldError, Masked } from '../ui'
import { hostedTags } from './hosted_controls'
import { ForumFields } from './settings'

function options(config: ForumConfig): ForumOptions {
  const types = (config.types ?? []).map(t => t.type).filter(isPostType)
  const def = config.default_type
  return {
    ...defaultForum,
    ...config,
    tags: hostedTags(config.tags ?? []),
    types: types.length ? types : defaultForum.types,
    default_type: isPostType(def) ? def : (types[0] ?? 'discussion'),
    post_roles: (config.post_roles ?? []).map(String),
    templates: Object.fromEntries((config.types ?? []).map(t => [t.type, t.template ?? ''])),
  }
}
type Action = (task: () => Promise<void>) => void
function TagForm({ id, tag, run }: { id: number; tag?: ForumTag; run: Action }) {
  const account = useAccount()
  const [name, setName] = useState(tag?.name ?? '')
  const [emoji, setEmoji] = useState(tag?.emoji ?? '')
  const [color, setColor] = useState(tag?.color ?? '')
  const [position, setPosition] = useState((tag?.position ?? 0) + 1)
  const [moderated, setModerated] = useState(!!tag?.moderated)
  const [remove, confirm] = useState(false)
  const save = () =>
    run(async () => {
      const body = {
        name: name.trim(),
        emoji: emoji.trim() || null,
        color: color || null,
        moderated,
      }
      if (tag)
        await sendTo(
          account,
          ask.call(ops.forum_tag_patch, {
            path: { id, tag: tag.id },
            body: { ...body, position: position - 1 },
          })
        )
      else {
        await sendTo(account, ask.call(ops.forum_tag_create, { path: { id }, body }))
        setName('')
        setEmoji('')
        setColor('')
        setModerated(false)
      }
    })
  return (
    <details>
      <summary className="cursor-pointer text-sm wrap-anywhere">
        {tag ? <Masked text={tag.name} /> : 'Add a tag'}
      </summary>
      <Surface pad="sm" tone="low" gap="sm">
        <Grid cols="phrase" gap="sm" align="end">
          <TextField
            label="Name"
            value={name}
            maxLength={FORUM_LIMIT.tagName}
            onChange={e => setName(e.target.value)}
          />
          <TextField
            label="Emoji"
            value={emoji}
            maxLength={32}
            onChange={e => setEmoji(e.target.value)}
          />
          {tag && (
            <TextField
              label="Position"
              type="number"
              min={1}
              max={FORUM_LIMIT.tags}
              value={position}
              onChange={e => setPosition(Number(e.target.value))}
            />
          )}
        </Grid>
        <Row gap="sm" wrap>
          <Row as="label" gap="sm" text="sm" wrap>
            Color
            <ColorInput named="outside" value={color || '#000000'} onChange={setColor} />
          </Row>
          {color && <Button onClick={() => setColor('')}>Clear color</Button>}
        </Row>
        <CheckRow
          label="Only moderators can apply this tag"
          checked={moderated}
          onChange={setModerated}
        />
        <Row gap="sm" wrap>
          <Button
            disabled={!name.trim() || position < 1 || position > FORUM_LIMIT.tags}
            onClick={save}
          >
            Save tag
          </Button>
          {tag && (
            <Button onClick={() => confirm(!remove)}>{remove ? 'Keep tag' : 'Remove tag'}</Button>
          )}
          {tag && remove && (
            <Button
              variant="danger"
              onClick={() =>
                run(async () => {
                  await sendTo(
                    account,
                    ask.call(ops.forum_tag_delete, { path: { id, tag: tag.id } })
                  )
                })
              }
            >
              Remove from every post
            </Button>
          )}
        </Row>
      </Surface>
    </details>
  )
}

function Moderators({ id, roles, run }: { id: number; roles: Role[]; run: Action }) {
  const account = useAccount()
  const [subject, setSubject] = useState('')
  const [role, setRole] = useState('')
  const [list, setList] = useState<string[]>([])
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    const task = new AbortController()
    void sendTo(
      account,
      ask.call(ops.forum_moderators_list, { path: { id }, signal: task.signal })
    ).then(
      entries => {
        if (!task.signal.aborted) setList(entries.map(m => m.subject))
      },
      () => {
        if (!task.signal.aborted) setFailed(true)
      }
    )
    return () => task.abort()
  }, [account, id])
  const update = (key: string, add: boolean) =>
    run(async () => {
      const path = { id, subject: key }
      await sendTo(
        account,
        add
          ? ask.call(ops.forum_moderators_add, { path })
          : ask.call(ops.forum_moderators_remove, { path })
      )
      setList(items => (add ? [...new Set([...items, key])] : items.filter(v => v !== key)))
      setRole('')
      setSubject('')
    })
  return (
    <Stack gap="xs">
      <h3 className="font-medium">Additional forum moderators</h3>
      {failed && <p role="alert">Could not load the moderator list.</p>}
      {list.map(key => (
        <Row key={key} gap="xs" wrap>
          <span className="min-w-0 grow basis-32 wrap-anywhere">
            {key.startsWith('r:') ? (
              <Covered what="role">
                <Masked text={roles.find(r => 'r:' + r.id === key)?.name ?? 'Removed role'} />
              </Covered>
            ) : (
              <Masked text={'@' + key.slice(2)} />
            )}
          </span>
          <Button onClick={() => update(key, false)}>Remove</Button>
        </Row>
      ))}
      <Row gap="xs" wrap>
        <TextField
          basis={48}
          fill={false}
          value={subject}
          label="Member username"
          labelShown={false}
          placeholder="Member username"
          onChange={e => setSubject(e.target.value)}
        />
        <Button
          size="md"
          disabled={!subject.trim()}
          onClick={() => update('u:' + subject.trim().toLowerCase(), true)}
        >
          Add member
        </Button>
      </Row>
      {!!roles.length && (
        <Row gap="xs" wrap>
          <Select
            label="Moderator role"
            labelShown={false}
            value={role}
            onChange={e => setRole(e.target.value)}
          >
            <option value="">Select a role</option>
            {roles.map(r => (
              <option key={r.id} value={r.id}>
                {r.name}
              </option>
            ))}
          </Select>
          <Button size="md" disabled={!role} onClick={() => update('r:' + role, true)}>
            Add role
          </Button>
        </Row>
      )}
    </Stack>
  )
}

export function HostedSettings({
  server,
  id,
  config,
  close,
  refresh,
}: {
  server: string
  id: number
  config: ForumConfig
  close(): void
  refresh(): Promise<void>
}) {
  const account = useAccount()
  const roles = useStore(s => s.servers[server]?.roles) ?? []
  const [value, setValue] = useState(() => options(config))
  const [version, setVersion] = useState(config.version)
  const [error, fail] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const run = async (task: () => Promise<void>) => {
    if (busy) return
    setBusy(true)
    fail(null)
    try {
      await task()
      await refresh()
    } catch (cause) {
      fail(cause instanceof Error ? cause.message : 'Could not save forum changes.')
    } finally {
      setBusy(false)
    }
  }
  const patch = (change: Partial<ForumOptions>) => setValue(current => ({ ...current, ...change }))
  const save = () =>
    void run(async () => {
      const { tags: _, templates, types, post_roles, ...settings } = value
      await sendTo(
        account,
        ask.call(ops.forum_patch, {
          path: { id },
          body: {
            ...settings,
            version,
            post_roles: value.posting === 'roles' ? post_roles.map(Number) : [],
            types: types.map(type => ({ type, template: templates[type]?.trim() || null })),
          },
        })
      )
      close()
    })
  return (
    <Dialog
      top
      full
      title="Forum settings"
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack as="fieldset" gap="lg" disabled={busy} look="wrap-anywhere">
        <h3 className="font-medium">Tags</h3>
        <p className="text-sm">Tag and moderator changes take effect immediately.</p>
        {config.tags?.map(t => (
          <TagForm key={JSON.stringify(t)} id={id} tag={t} run={run} />
        ))}
        {(config.tags?.length ?? 0) < FORUM_LIMIT.tags && <TagForm id={id} run={run} />}
        <Moderators id={id} roles={roles} run={run} />
        <ForumFields
          hosted
          available={roles.map(r => ({ id: String(r.id), name: r.name }))}
          value={value}
          patch={patch}
        />
        {version !== config.version && <p role="alert">Settings changed. Reload before saving.</p>}
        <FieldError message={error} />
        <Row gap="sm" wrap justify="end">
          <Button onClick={close}>Cancel</Button>
          <Button
            onClick={() =>
              void run(async () => {
                const fresh = await sendTo(account, ask.call(ops.forum_get, { path: { id } }))
                setValue(options(fresh))
                setVersion(fresh.version)
              })
            }
          >
            Reload settings
          </Button>
          <Button
            variant="filled"
            busy={busy}
            disabled={
              version !== config.version || (value.posting === 'roles' && !value.post_roles.length)
            }
            onClick={save}
          >
            Save settings
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
