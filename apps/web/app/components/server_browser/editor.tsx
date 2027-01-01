'use client'

import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react'
import { useMemo, useState } from 'react'
import { useClock } from '../../lib/client/react'
import { fromLive } from '../../lib/load'
import type { AppTile } from '../../lib/server_browser/apps'
import { connectivity } from '../../lib/platform/offline_status'
import { Refreshed } from '../loaded'
import { isUnsupported } from '../../lib/place/feature'
import { constant, type Live } from '../../lib/place/live'
import { previewEditor, type EditState, type PreviewEditor } from '../../lib/place/preview_editor'
import { useFeature, useLive } from '../../lib/place/react'
import {
  add,
  candidate,
  changeBlock,
  move,
  withAudience,
  type BlockKind,
} from '../../lib/server_browser/draft'
import {
  MAX_BLOCKS,
  MAX_NOTE,
  MAX_TOPIC,
  MAX_TOPICS,
  blockKey,
  defaultLayout,
  sameLayout,
  samePreview,
  visibleBlocks,
  type Audience,
  type Block,
  type PreviewLayout,
} from '../../lib/server_browser/preview'
import { resize, sizeOf, type BlockSize } from '../../lib/server_browser/size'
import { useMask, useStore } from '../../lib/store'
import { errorText } from '../../lib/slices/ctx'
import { Button, CheckRow, IconButton } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Name, NameInput, NameSelect } from '../name'
import { Notice } from '../notices'
import { ProfileBanner } from '../profile_banner'
import { Chips, FieldError } from '../ui'
import { useUnsaved } from '../unsaved'
import { Blocks } from './blocks'
import { PreviewIcon } from './card'

const labels: Record<BlockKind, string> = {
  about: 'Description',
  note: 'Short note',
  topics: 'Topics',
  members: 'Members',
  online: 'Online now',
  voice: 'In voice',
  events: 'Next event',
  app: 'Workspace app',
  channel: 'Featured channel',
}

function Fields({
  block,
  draft,
  apps,
  editor,
  update,
}: {
  block: Block
  draft: PreviewLayout
  apps: AppTile[]
  editor: PreviewEditor
  update(value: Block): void
}) {
  const mask = useMask(editor.name.own)
  switch (block.kind) {
    case 'events':
      return (
        <p className="text-xs text-on-surface-variant">
          Shows the next scheduled event in an open voice channel the member can view. Hidden when
          there are no upcoming events.
        </p>
      )
    case 'note':
      return (
        <Stack as="label" gap="xs" text="sm">
          <NameInput
            aria-label="Note"
            value={block.text}
            placeholder="What’s happening?"
            maxLength={MAX_NOTE}
            onChange={e => update({ ...block, text: e.target.value })}
          />
          <span className="text-xs text-on-surface-variant">
            {block.text.length} / {MAX_NOTE}
          </span>
        </Stack>
      )
    case 'topics':
      return (
        <Stack gap="xs">
          {block.tags.map((text, i) => (
            <Row key={i} gap="xs">
              <NameInput
                aria-label={'Topic ' + (i + 1)}
                value={text}
                maxLength={MAX_TOPIC}
                placeholder="Topic"
                onChange={e =>
                  update({
                    ...block,
                    tags: block.tags.map((tag, j) => (i === j ? e.target.value : tag)),
                  })
                }
              />
              {block.tags.length > 1 && (
                <IconButton
                  icon={Trash2}
                  label="Remove topic"
                  onClick={() => update({ ...block, tags: block.tags.filter((_, j) => j !== i) })}
                />
              )}
            </Row>
          ))}
          {block.tags.length < MAX_TOPICS && (
            <Button
              variant="text"
              icon={Plus}
              place="self-start"
              onClick={() => update({ ...block, tags: [...block.tags, ''] })}
            >
              Add topic
            </Button>
          )}
        </Stack>
      )
    case 'app': {
      return (
        <NameSelect
          aria-label="Featured workspace app"
          value={block.app}
          onChange={e => {
            const app = apps.find(item => item.id === Number(e.target.value))
            if (app) update({ ...block, app: app.id })
          }}
        >
          {!apps.some(item => item.id === block.app) && (
            <option disabled value={block.app}>
              App unavailable
            </option>
          )}
          {apps.map(item => (
            <option key={item.id} value={item.id}>
              {mask(item.title)}
            </option>
          ))}
        </NameSelect>
      )
    }
    case 'channel': {
      const channels = Array.from(editor.facts.channels)
      const selected = new Set(
        draft.blocks.flatMap(b => (b !== block && b.kind === 'channel' ? [b.id] : []))
      )
      const index = channels.findIndex(([id]) => id === block.id)
      return (
        <>
          <NameSelect
            aria-label="Featured channel"
            value={index}
            onChange={e => {
              const channel = channels[Number(e.target.value)]
              if (channel)
                update({
                  ...block,
                  id: channel[0],
                  snippet: channel[1].kind === 'text' ? block.snippet : undefined,
                })
            }}
          >
            {index < 0 && (
              <option disabled value={-1}>
                Choose another channel
              </option>
            )}
            {channels.map(([id, ch], i) => (
              <option key={id} value={i} disabled={selected.has(id)}>
                {ch.kind === 'voice' ? 'Voice · ' : '#'}
                {mask(ch.name)}
              </option>
            ))}
          </NameSelect>
          {channels[index]?.[1].kind === 'text' && (
            <CheckRow
              label="Show the latest message"
              line="Only when the member can read it on this device. Temporary messages stay hidden."
              checked={block.snippet === true}
              onChange={on => update({ ...block, snippet: on || undefined })}
            />
          )}
        </>
      )
    }
    default:
      return null
  }
}

const hiddenPreview = 'Previews are hidden in streamer mode.'
type EditorProps = { editor: PreviewEditor; streamer: boolean }

function Form({ editor, streamer, apps }: EditorProps & { apps: AppTile[] }) {
  const [base, setBase] = useState(editor.saved)
  const [draft, setDraft] = useState(base.layout)
  const [audience, setAudience] = useState<Audience>('members')
  const [saving, setSaving] = useState(false)
  const [error, fail] = useState<string | null>(null)
  const mask = useMask(editor.name.own)
  const { facts } = editor
  const layout = candidate(draft)
  const dirty = !sameLayout(base.layout, draft)
  const stale = !samePreview(base, editor.saved)
  const missing = draft.blocks.some(b => b.kind === 'channel' && !facts.channels.has(b.id))
  const valid = !streamer && !!layout && !missing && !stale
  const change = (value: PreviewLayout) => {
    setDraft(value)
    fail(null)
  }
  const reset = () => {
    setBase(editor.saved)
    change(editor.saved.layout)
  }
  if (stale && !dirty && !saving) reset()
  async function save() {
    if (!dirty || !valid || !layout || saving) return
    setSaving(true)
    fail(null)
    try {
      await editor.commit(layout)
      setBase({ layout, revision: base.revision + 1 })
      setDraft(layout)
    } catch (e) {
      fail(errorText(e))
    } finally {
      setSaving(false)
    }
  }
  const inPage = useUnsaved({ dirty, valid, saving, save, reset })
  if (streamer) return <Notice line={hiddenPreview} icon="none" />
  const blocks = visibleBlocks(draft, facts, audience, mask)
  const channelIds = Array.from(facts.channels.keys())
  return (
    <Stack as="section" gap="md" aria-label="Server preview">
      <Row gap="sm" justify="between" wrap>
        <h2 className="font-semibold">Server preview</h2>
        <Chips<Audience>
          label="Preview as"
          value={audience}
          onChange={setAudience}
          options={[
            { value: 'members', label: 'Member' },
            { value: 'invite', label: 'Invite' },
          ]}
        />
      </Row>
      <Surface pad="lg" gap="md" tone="low" border>
        {editor.banner && <ProfileBanner background={editor.banner} size="xs" rounded />}
        <Row gap="sm">
          <PreviewIcon glyph={editor.glyph} />
          <Name of={editor.name} fit="line" look="font-semibold text-base" />
        </Row>
        <Blocks blocks={blocks} />
      </Surface>
      <p className="text-sm text-on-surface-variant">
        Two small blocks fit side by side. Wide blocks fill a row. People see only the channels they
        can open. Counts depend on their permissions. Keep private information out of notes and
        topics.
      </p>
      <Stack as="fieldset" gap="sm" disabled={saving}>
        {draft.blocks.map((block, i) => (
          <Surface key={blockKey(block)} pad="md" gap="sm" tone="base">
            <Row gap="xs" role="group" aria-label={labels[block.kind]}>
              <span className="min-w-0 flex-1 text-sm font-medium">{labels[block.kind]}</span>
              <IconButton
                icon={ArrowUp}
                size="sm"
                label="Move up"
                disabled={i === 0}
                onClick={() => change(move(draft, block, -1))}
              />
              <IconButton
                icon={ArrowDown}
                size="sm"
                label="Move down"
                disabled={i === draft.blocks.length - 1}
                onClick={() => change(move(draft, block, 1))}
              />
              <IconButton
                icon={Trash2}
                size="sm"
                label="Remove block"
                onClick={() => change(changeBlock(draft, block, null))}
              />
            </Row>
            <Chips<BlockSize>
              label={labels[block.kind] + ' width'}
              value={sizeOf(block)}
              onChange={size => change(changeBlock(draft, block, resize(block, size)))}
              options={[
                { value: 'small', label: 'Small' },
                { value: 'wide', label: 'Wide' },
              ]}
              compact
              automatic
            />
            <Fields
              editor={editor}
              block={block}
              draft={draft}
              apps={apps}
              update={next => change(changeBlock(draft, block, next))}
            />
            {(block.kind === 'about' || block.kind === 'note' || block.kind === 'topics') && (
              <CheckRow
                label="Also show on invites"
                checked={block.audience === 'invite'}
                onChange={on =>
                  change(changeBlock(draft, block, withAudience(block, on ? 'invite' : 'members')))
                }
              />
            )}
          </Surface>
        ))}
        {draft.blocks.length < MAX_BLOCKS && (
          <Grid cols={{ base: 1, sm: 2 }} gap="xs" role="group" aria-label="Add to preview">
            {(Object.keys(labels) as BlockKind[]).map(kind => {
              const added = add(draft, kind, channelIds, apps[0]?.id)
              return added === draft ? null : (
                <Button key={kind} variant="tonal" icon={Plus} onClick={() => change(added)}>
                  {labels[kind]}
                </Button>
              )
            })}
          </Grid>
        )}
        <Button variant="text" place="self-start" onClick={() => change(defaultLayout)}>
          Use default preview
        </Button>
      </Stack>
      {stale && dirty && !saving ? (
        <Notice line="Someone else changed this preview. Reload it to edit the latest version.">
          <Button variant="tonal" onClick={reset}>
            Reload preview
          </Button>
        </Notice>
      ) : (
        <FieldError
          message={
            error ??
            (missing
              ? 'Choose another channel or remove it.'
              : !layout
                ? 'Use a short note and distinct, nonempty topics.'
                : null)
          }
        />
      )}
      {!inPage && dirty && (
        <Row gap="sm" justify="end">
          <Button variant="text" disabled={saving} onClick={reset}>
            Reset
          </Button>
          <Button
            variant="filled"
            busy={saving}
            disabled={saving || !valid}
            onClick={() => void save()}
          >
            Save preview
          </Button>
        </Row>
      )}
    </Stack>
  )
}

// Keep the form mounted across connection, app permission and streamer mode changes.
function WorkspaceForm({ editor, streamer }: EditorProps) {
  const online = useLive(connectivity)
  const clock = useClock()
  const empty = useMemo(
    () => fromLive<AppTile[], AppTile[]>(clock, constant([]), (rows, make) => make.ready(rows)),
    [clock]
  )
  const load = useLive(online && !streamer ? (editor.facts.apps ?? empty) : empty)
  return (
    <Refreshed load={load} known={[]}>
      {(apps, notice) => <Form editor={editor} streamer={streamer} apps={notice ? [] : apps} />}
    </Refreshed>
  )
}

function Current({ source }: { source: Live<EditState> }) {
  const state = useLive(source)
  const streamer = useStore(s => s.streamer)
  return 'reason' in state ? (
    <Notice line={streamer ? hiddenPreview : state.reason} icon="none" />
  ) : (
    <WorkspaceForm key={state.key} editor={state} streamer={streamer} />
  )
}

export function ServerPreviewEditor() {
  const source = useFeature(previewEditor)
  return isUnsupported(source) ? (
    <Notice line={source.line} icon="none" />
  ) : (
    <Current source={source} />
  )
}
