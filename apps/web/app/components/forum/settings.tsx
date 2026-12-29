'use client'

import { useRef, useState } from 'react'
import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react'
import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import { labelWith, notAName } from '../../lib/label'
import { newShortId } from '../../lib/p2p/server/types'
import { canonical } from '../../lib/p2p/canonical'
import { isEventId } from '../../lib/p2p/content'
import {
  applyPreset,
  ARCHIVE_DELAYS,
  PEER_VOTE_PRIVACY,
  FORUM_LIMIT,
  POST_TYPES,
  presets,
  sortChoices,
  type ForumOptions,
  type ForumTag,
} from '../../lib/forum/rules'
import { errorText } from '../../lib/slices/ctx'
import { Button, CheckRow, ColorInput, IconButton, TextArea, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Dialog, DialogActions, FieldError, Masked } from '../ui'
import type { Forum } from './compose'
import { labelOf, Pick } from './fields'

const archives = ARCHIVE_DELAYS.map(String)
const archiveLabels = ['Never', '1 hour', '1 day', '3 days', '1 week', '30 days']

function TagEditor({
  value,
  onChange,
}: {
  value: readonly ForumTag[]
  onChange(tags: ForumTag[]): void
}) {
  const set = (list: readonly ForumTag[]) => onChange(list.map((t, pos) => ({ ...t, pos })))
  const move = (from: number, by: number) => {
    const next = value.slice()
    const [item] = next.splice(from, 1)
    next.splice(from + by, 0, item)
    set(next)
  }
  const [remove, ask] = useState<string | null>(null)
  return (
    <Stack gap="sm">
      <Row gap="sm" wrap>
        <h3 className="font-medium">Tags</h3>
        <Button
          icon={Plus}
          disabled={value.length >= FORUM_LIMIT.tags}
          onClick={() => set([...value, { id: newShortId(), name: '', pos: value.length }])}
        >
          Add tag
        </Button>
      </Row>
      {value.map((t, i) => (
        <Surface key={t.id} tone="low" pad="sm" gap="xs">
          <Row gap="xs" wrap>
            <TextField
              label={labelWith`Tag ${i + 1} name`}
              labelShown={false}
              basis={48}
              fill={false}
              maxLength={2 * FORUM_LIMIT.tagName}
              required
              value={t.name}
              onChange={event =>
                set(value.map(tag => (tag === t ? { ...tag, name: event.target.value } : tag)))
              }
            />
            <Row gap="2xs" wrap place="ml-auto max-w-full" justify="end">
              <IconButton
                label="Move tag up"
                icon={ArrowUp}
                disabled={!i}
                onClick={() => move(i, -1)}
              />
              <IconButton
                label="Move tag down"
                icon={ArrowDown}
                disabled={i === value.length - 1}
                onClick={() => move(i, 1)}
              />
              <IconButton
                label="Remove tag"
                icon={Trash2}
                tone="danger"
                onClick={() => ask(t.id)}
              />
            </Row>
          </Row>
          <Row gap="xs" wrap align="end">
            <TextField
              label="Emoji"
              width={24}
              fill={false}
              value={t.emoji ?? ''}
              maxLength={32}
              onChange={e => {
                const { emoji: _, ...rest } = t
                const emoji = e.currentTarget.value.trim()
                set(value.map(tag => (tag !== t ? tag : emoji ? { ...rest, emoji } : rest)))
              }}
            />
            <Row as="label" gap="sm" text="sm" wrap>
              Color
              <ColorInput
                named="outside"
                value={'#' + (t.color ?? 0).toString(16).padStart(6, '0')}
                onChange={hex => {
                  const color = parseInt(hex.slice(1), 16)
                  set(value.map(tag => (tag === t ? { ...tag, color } : tag)))
                }}
              />
            </Row>
            {t.color !== undefined && (
              <Button
                onClick={() => {
                  const { color: _, ...rest } = t
                  set(value.map(tag => (tag === t ? rest : tag)))
                }}
              >
                Clear color
              </Button>
            )}
          </Row>
          <CheckRow
            label="Only moderators can apply this tag"
            checked={!!t.mod}
            onChange={checked => {
              const { mod: _, ...rest } = t
              set(value.map(tag => (tag !== t ? tag : checked ? { ...rest, mod: true } : rest)))
            }}
          />
          {remove === t.id && (
            <Stack gap="xs">
              <p className="text-sm">Saving will remove this tag from every post.</p>
              <Row gap="sm" justify="end" wrap>
                <Button onClick={() => ask(null)}>Keep tag</Button>
                <Button
                  variant="danger"
                  onClick={() => {
                    set(value.filter(tag => tag !== t))
                    ask(null)
                  }}
                >
                  Remove tag
                </Button>
              </Row>
            </Stack>
          )}
        </Surface>
      ))}
    </Stack>
  )
}

export function ForumSettings({ forum, close }: { forum: Forum; close(): void }) {
  const app = useP2pApp()!
  const roles = useP2p(s => s.servers[forum.room]?.roles)
  const [before, setBefore] = useState(forum.options)
  const [value, set] = useState(before)
  const [confirm, ask] = useState<'close' | 'reload' | null>(null)
  const [busy, setBusy] = useState(false)
  const lock = useRef(false)
  const [error, fail] = useState<string | null>(null)
  // Intermediate edits can be non-NFC or fractional. Only signed snapshots
  // should pass through the canonical encoder.
  const changed = JSON.stringify(before) !== JSON.stringify(value)
  const conflict = canonical(forum.options) !== canonical(before)
  const available = roles?.filter(r => isEventId(r.id)) ?? []
  const reload = () => {
    setBefore(forum.options)
    set(forum.options)
    fail(null)
    ask(null)
  }
  const patch = (diff: Partial<ForumOptions>) => {
    set({ ...value, ...diff })
    fail(null)
  }
  const cancel = () => {
    if (lock.current) return
    if (confirm) ask(null)
    else if (changed) ask('close')
    else close()
  }
  const save = async () => {
    if (lock.current || conflict || !changed) return
    lock.current = true
    setBusy(true)
    try {
      const count = await app.p2pServer.saveForum(forum.room, forum.ch, before, value)
      if (count === null) throw new Error('The forum is unavailable.')
      close()
    } catch (e) {
      fail(errorText(e))
    } finally {
      lock.current = false
      setBusy(false)
    }
  }
  if (confirm)
    return (
      <Dialog top title="Discard changes?" onClose={cancel}>
        <Row gap="sm" wrap justify="end">
          <Button autoFocus onClick={cancel}>
            Keep editing
          </Button>
          <Button variant="filled-danger" onClick={confirm === 'reload' ? reload : close}>
            {confirm === 'reload' ? 'Discard and reload' : 'Discard'}
          </Button>
        </Row>
      </Dialog>
    )
  return (
    <Dialog top full title="Forum settings" onClose={cancel}>
      <Stack
        gap="lg"
        as="form"
        onSubmit={e => {
          e.preventDefault()
          void save()
        }}
      >
        <Stack as="fieldset" disabled={busy} gap="lg" look="wrap-anywhere">
          {conflict && !busy && (
            <Surface tone="low" pad="sm" gap="sm">
              <p role="alert">Someone changed these settings. Reload to see the latest version.</p>
              <Button onClick={() => (changed ? ask('reload') : reload())}>Reload settings</Button>
            </Surface>
          )}
          <ForumFields available={available} value={value} patch={patch} />
        </Stack>
        <FieldError message={error} />
        <DialogActions onCancel={cancel} busy={busy}>
          <Button
            type="submit"
            busy={busy}
            variant="filled"
            disabled={busy || conflict || !changed}
          >
            Save
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

export function ForumFields({
  value,
  available,
  patch,
  hosted = false,
}: {
  value: ForumOptions
  available: readonly { id: string; name: string }[]
  patch(diff: Partial<ForumOptions>): void
  hosted?: boolean
}) {
  const selected = available.filter(r => value.post_roles.includes(r.id)).map(r => r.id)
  return (
    <>
      <Stack gap="xs">
        <h3 className="font-medium">Start from a preset</h3>
        <p className="text-sm text-on-surface-variant">
          Presets keep tags, guidelines and templates. Only moderators can post with the
          Announcements preset.
        </p>
        <Row gap="xs" wrap>
          {Object.entries(presets)
            .filter(([, preset]) => hosted || preset !== presets.Media)
            .map(([name, preset]) => (
              <Button key={name} variant="tonal" onClick={() => patch(applyPreset(value, preset))}>
                {name}
              </Button>
            ))}
        </Row>
      </Stack>
      <Pick
        label="Who can start posts"
        choices={['members', 'moderators', 'roles'] as const}
        value={value.posting}
        onChange={posting => patch({ posting })}
      />
      {value.posting === 'roles' && (
        <Stack gap="xs">
          {!available.length && (
            <p className="text-sm">Create a role first or choose another posting permission.</p>
          )}
          {available.map(role => (
            <CheckRow
              key={role.id}
              label={
                <Covered what="role">
                  <Masked text={role.name} />
                </Covered>
              }
              checked={selected.includes(role.id)}
              disabled={selected.length >= FORUM_LIMIT.roles && !selected.includes(role.id)}
              onChange={on =>
                patch({
                  post_roles: on ? [...selected, role.id] : selected.filter(id => id !== role.id),
                })
              }
            />
          ))}
        </Stack>
      )}
      <TextArea
        label="Guidelines"
        rows={4}
        value={value.guidelines}
        maxLength={2 * FORUM_LIMIT.guidelines}
        onChange={e => patch({ guidelines: e.target.value })}
      />
      <Stack gap="xs">
        <h3 className="font-medium">Post types</h3>
        {POST_TYPES.filter(t => hosted || t !== 'media' || value.types.includes(t)).map(t => (
          <CheckRow
            key={t}
            label={labelOf(t)}
            checked={value.types.includes(t)}
            disabled={value.types.length === 1 && value.types.includes(t)}
            onChange={on => {
              const types = on ? [...value.types, t] : value.types.filter(x => x !== t)
              patch({
                types,
                default_type: types.includes(value.default_type) ? value.default_type : types[0],
              })
            }}
          />
        ))}
        <Pick
          label="Default type"
          choices={value.types}
          value={value.default_type}
          onChange={default_type => patch({ default_type })}
        />
        {value.types.map(t => (
          <TextArea
            key={t}
            label={notAName(labelOf(t) + ' template')}
            rows={2}
            maxLength={2 * FORUM_LIMIT.template}
            value={value.templates[t] ?? ''}
            onChange={e => patch({ templates: { ...value.templates, [t]: e.target.value } })}
          />
        ))}
      </Stack>
      {!hosted && <TagEditor value={value.tags} onChange={tags => patch({ tags })} />}
      <CheckRow
        label="Require a tag"
        checked={value.require_tag}
        onChange={require_tag => patch({ require_tag })}
      />
      <Pick
        label="Votes"
        choices={['off', 'up', 'updown'] as const}
        name={v => (v === 'off' ? 'Off' : v === 'up' ? 'Upvotes' : 'Upvotes and downvotes')}
        value={value.votes}
        onChange={votes =>
          patch({
            votes,
            ...(!sortChoices(votes).includes(value.sort) ? { sort: 'activity' } : {}),
          })
        }
      />
      {value.votes !== 'off' && (
        <p className="text-sm text-on-surface-variant">
          {hosted
            ? 'Members see counts and their own vote. The instance operator can identify voters.'
            : PEER_VOTE_PRIVACY}
        </p>
      )}
      <Pick
        label="Layout"
        choices={['list', 'gallery'] as const}
        value={value.layout}
        onChange={layout => patch({ layout })}
      />
      <Pick
        label="Sort by"
        choices={sortChoices(value.votes)}
        value={value.sort}
        onChange={sort => patch({ sort })}
      />
      <Pick
        label="Archive inactive posts after"
        choices={archives}
        value={archives.find(v => Number(v) === value.archive_after) ?? '0'}
        name={v => archiveLabels[archives.indexOf(v)]}
        onChange={v => patch({ archive_after: Number(v) })}
      />
      <TextField
        label="Seconds between replies"
        type="number"
        min={0}
        max={FORUM_LIMIT.slow}
        value={value.reply_slowmode}
        onChange={e => patch({ reply_slowmode: Number(e.target.value) })}
      />
      <Pick
        label="Close solved questions after"
        choices={
          archives.includes(String(value.close_solved_after))
            ? archives
            : [...archives, String(value.close_solved_after)]
        }
        value={String(value.close_solved_after)}
        name={v => archiveLabels[archives.indexOf(v)] ?? v + ' seconds'}
        onChange={v => patch({ close_solved_after: Number(v) })}
      />

      {hosted && (
        <CheckRow
          label="Follow new posts and first replies automatically"
          checked={value.auto_follow}
          onChange={auto_follow => patch({ auto_follow })}
        />
      )}
    </>
  )
}
