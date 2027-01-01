'use client'
import { useState } from 'react'
import { copyText } from '../lib/clipboard'
import { useStore, errorText } from '../lib/store'
import { featureAt, isUnsupported } from '../lib/place/feature'
import {
  FRAME_MODE_LABELS,
  frames,
  type FrameChannel,
  type FrameConfig,
  type FrameFacts,
  type FrameRow,
  type PlaceFrames,
} from '../lib/place/frames'
import type { HostedServer, P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { embedCode, type WidgetMode } from '../lib/widgets'
import { Button, CheckRow, Select, TextArea } from './controls'
import { Loaded, More, usePages, useRefreshWhen } from './loaded'
import { Row, Stack } from './layout'

const Note = ({ children }: { children: React.ReactNode }) => (
  <p className="text-sm text-on-surface-variant">{children}</p>
)

// The frames of a server or a P2P server: the channels a page outside the app may embed.
export function WidgetSettings({ place }: { place: HostedServer | P2pRoom }) {
  const feature = featureAt(frames, place)
  return (
    <Stack as="section" aria-label="Widgets" gap="sm" data-frames>
      {isUnsupported(feature) ? (
        <Note>{feature.line}</Note>
      ) : (
        <WidgetBody key={place.id} feature={feature} />
      )}
    </Stack>
  )
}

function WidgetBody({ feature }: { feature: PlaceFrames }) {
  const facts = useLive(feature.facts)
  if (facts.off !== null) return <Note>{facts.off}</Note>
  return <WidgetPicker feature={feature} facts={facts} />
}

export function useWidgetSelection() {
  const [selection, setSelection] = useState({ key: '' })
  const select = (key: string) => setSelection({ key })
  const finish = (key: string) =>
    setSelection(current => (current === selection ? { key } : current))
  return { selected: selection.key, select, finish }
}

function WidgetPicker({ feature, facts }: { feature: PlaceFrames; facts: FrameFacts }) {
  const { selected, select, finish } = useWidgetSelection()
  const names = new Map(facts.channels.map(c => [c.key, c.name]))
  const [load, source] = usePages(feature.page, (row: FrameRow) => row.key, [feature], {
    showEmpty: false,
  })
  useRefreshWhen(source, facts.rev)
  return (
    <Loaded load={load} what="the widgets">
      {pages => {
        const put = (row: FrameRow) => {
          source.change(rows => [...rows.filter(r => r.key !== row.key), row])
          finish(row.key)
        }
        const full = facts.max !== null && pages.items.length >= facts.max
        return (
          <>
            <label className="block text-sm">
              Widget
              <Select
                label="Widget"
                labelShown={false}
                fill
                value={selected}
                onChange={e => select(e.target.value)}
              >
                <option value="">New widget</option>
                {pages.items.map(w => (
                  <option key={w.key} value={w.key}>
                    {names.get(w.channel) ?? 'Unknown channel'} · {FRAME_MODE_LABELS[w.mode]}
                    {w.enabled ? '' : ' (disabled)'}
                  </option>
                ))}
              </Select>
            </label>
            <More pages={pages} label="Load more widgets" />
            <WidgetForm
              key={selected}
              widget={pages.items.find(w => w.key === selected)}
              channels={facts.channels}
              modes={facts.modes}
              locked={
                facts.locked ??
                (full && !selected ? 'This server has the most widgets it can have.' : null)
              }
              save={async body => put(await feature.save(selected || null, body))}
              renew={feature.renew && (async row => put(await feature.renew!(row)))}
              remove={
                feature.remove &&
                (async row => {
                  await feature.remove!(row)
                  source.change(rows => rows.filter(r => r.key !== row.key))
                  finish('')
                })
              }
            />
            {facts.note && <Note>{facts.note}</Note>}
          </>
        )
      }}
    </Loaded>
  )
}

const modesFor = (modes: readonly WidgetMode[], channel?: FrameChannel) =>
  modes.filter(m =>
    channel?.voice
      ? m === 'voice' || m === 'members'
      : m !== 'voice' && !(channel?.forum && m === 'public_chat')
  )

function WidgetForm({
  widget,
  channels,
  modes,
  locked,
  save,
  renew,
  remove,
}: {
  widget?: FrameRow
  channels: FrameChannel[]
  modes: readonly WidgetMode[]
  locked: string | null
  save: (body: FrameConfig) => Promise<void>
  renew: ((row: FrameRow) => Promise<void>) | null
  remove: ((row: FrameRow) => Promise<void>) | null
}) {
  const [channel, setChannel] = useState(widget?.channel ?? channels[0]?.key ?? '')
  const find = (key: string) => channels.find(c => c.key === key)
  const selected = find(channel)
  const choices = modesFor(modes, selected)
  const [mode, setMode] = useState<WidgetMode>(
    widget && choices.includes(widget.mode) ? widget.mode : choices[0]
  )
  const [origins, setOrigins] = useState(widget?.origins.join('\n') ?? '')
  const [composer, setComposer] = useState(widget?.composer ?? true)
  const [enabled, setEnabled] = useState(widget?.enabled ?? true)
  const [message, setMessage] = useState('')
  const [busy, setBusy] = useState(false)
  const [preview, setPreview] = useState(false)
  const streamer = useStore(s => s.streamer)
  const savedVoice = widget ? find(widget.channel)?.voice === true : false
  const url = widget?.url ?? ''
  const code = embedCode(url, savedVoice)
  const act = async (run: () => Promise<void>, done: string) => {
    setBusy(true)
    setMessage('')
    setPreview(false)
    try {
      await run()
      setMessage(done)
    } catch (e) {
      setMessage(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="md">
      <label className="block text-sm">
        Widget channel
        <Select
          label="Widget channel"
          labelShown={false}
          fill
          value={channel}
          disabled={locked !== null}
          onChange={e => {
            const key = e.target.value
            setChannel(key)
            setMode(modesFor(modes, find(key))[0])
          }}
        >
          {channels.map(c => (
            <option key={c.key} value={c.key}>
              {c.name}
            </option>
          ))}
        </Select>
      </label>
      <label className="block text-sm">
        Widget access
        <Select
          label="Widget access"
          labelShown={false}
          fill
          value={mode}
          disabled={locked !== null}
          onChange={e => setMode(e.target.value as WidgetMode)}
        >
          {choices.map(m => (
            <option key={m} value={m}>
              {FRAME_MODE_LABELS[m]}
            </option>
          ))}
        </Select>
      </label>
      <label className="block text-sm">
        Allowed parent origins, one per line
        <TextArea
          named="outside"
          rows={2}
          placeholder="https://community.example"
          value={origins}
          disabled={locked !== null}
          onChange={e => setOrigins(e.target.value)}
        />
      </label>
      <Row gap="none" wrap>
        <CheckRow
          checked={enabled}
          disabled={locked !== null}
          onChange={setEnabled}
          label="Enabled"
          place="w-fit"
        />
        {selected?.forum && (
          <Note>Forum widgets are read-only. Open the app to post or reply.</Note>
        )}
        {!selected?.voice && !selected?.forum && ['public_chat', 'members'].includes(mode) && (
          <CheckRow
            checked={composer}
            disabled={locked !== null}
            onChange={setComposer}
            label="Show chat composer"
            place="w-fit"
          />
        )}
      </Row>
      <Row gap="sm" wrap>
        <Button
          variant="filled"
          size="md"
          disabled={!channel || busy || locked !== null}
          onClick={() =>
            act(
              () =>
                save({
                  channel,
                  mode,
                  enabled,
                  composer: !selected?.forum && composer,
                  origins: origins
                    .split('\n')
                    .map(s => s.trim())
                    .filter(Boolean),
                }),
              'Saved'
            )
          }
        >
          Save widget
        </Button>
        {widget && renew && widget.mode === 'read_link' && (
          <Button
            disabled={busy || locked !== null}
            onClick={() => act(() => renew(widget), 'The old link no longer works')}
          >
            New link
          </Button>
        )}
        {widget && remove && (
          <Button
            variant="danger"
            disabled={busy || locked !== null}
            onClick={() => act(() => remove(widget), 'Removed')}
          >
            Remove widget
          </Button>
        )}
      </Row>
      {locked !== null && <Note>{locked}</Note>}
      {widget?.enabled && !url && (
        <Note>The embed code shows once the site that serves this widget has it.</Note>
      )}
      {widget?.enabled && url && (
        <>
          <label className="block text-sm">
            Embed code
            <TextArea
              mono
              textSize="xs"
              label="Embed code"
              labelShown={false}
              rows={3}
              readOnly
              value={code}
            />
          </label>
          <Row gap="sm" wrap>
            <Button
              onClick={async () =>
                setMessage((await copyText(code)) ? 'Copied' : 'Select the embed code to copy it.')
              }
            >
              Copy embed code
            </Button>
            <Button onClick={() => setPreview(v => !v)}>
              {preview ? 'Close preview' : 'Preview widget'}
            </Button>
          </Row>
          {preview && (
            <iframe
              className="h-72 w-full rounded-lg edge-outline"
              title="Widget preview"
              data-preview-streamer={streamer ? 'on' : 'off'}
              src={url}
              allow={savedVoice ? 'microphone' : undefined}
            />
          )}
        </>
      )}
      {message && (
        <p role="status" className="text-sm">
          {message}
        </p>
      )}
    </Stack>
  )
}
