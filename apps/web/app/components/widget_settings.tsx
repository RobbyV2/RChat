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
import { Button } from './controls'
import { Loaded, More, usePages } from './loaded'
import { Row, Stack } from './layout'
import { fieldCls } from './ui'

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

function WidgetPicker({ feature, facts }: { feature: PlaceFrames; facts: FrameFacts }) {
  const [selected, setSelected] = useState('')
  const names = new Map(facts.channels.map(c => [c.key, c.name]))
  const [load, source] = usePages(feature.page, (row: FrameRow) => row.key, [feature, facts.rev], {
    showEmpty: false,
  })
  return (
    <Loaded load={load} what="the widgets">
      {pages => {
        const put = (row: FrameRow) => {
          source.change(rows => [...rows.filter(r => r.key !== row.key), row])
          setSelected(row.key)
        }
        const full = facts.max !== null && pages.items.length >= facts.max
        return (
          <>
            <label className="block text-sm">
              Widget
              <select
                aria-label="Widget"
                className={fieldCls + ' w-full cursor-pointer'}
                value={selected}
                onChange={e => setSelected(e.target.value)}
              >
                <option value="">New widget</option>
                {pages.items.map(w => (
                  <option key={w.key} value={w.key}>
                    {names.get(w.channel) ?? 'Unknown channel'} · {FRAME_MODE_LABELS[w.mode]}
                    {w.enabled ? '' : ' (disabled)'}
                  </option>
                ))}
              </select>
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
                  setSelected('')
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

const modesFor = (modes: readonly WidgetMode[], voice: boolean) =>
  modes.filter(m => (voice ? m === 'voice' || m === 'members' : m !== 'voice'))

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
  const isVoice = (key: string) => channels.find(c => c.key === key)?.voice === true
  const voice = isVoice(channel)
  const [mode, setMode] = useState<WidgetMode>(widget?.mode ?? modesFor(modes, voice)[0])
  const [origins, setOrigins] = useState(widget?.origins.join('\n') ?? '')
  const [composer, setComposer] = useState(widget?.composer ?? true)
  const [enabled, setEnabled] = useState(widget?.enabled ?? true)
  const [message, setMessage] = useState('')
  const [busy, setBusy] = useState(false)
  const [preview, setPreview] = useState(false)
  const streamer = useStore(s => s.streamer)
  const savedVoice = widget ? isVoice(widget.channel) : false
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
        <select
          aria-label="Widget channel"
          className={fieldCls + ' w-full cursor-pointer'}
          value={channel}
          disabled={locked !== null}
          onChange={e => {
            const key = e.target.value
            setChannel(key)
            setMode(modesFor(modes, isVoice(key))[0])
          }}
        >
          {channels.map(c => (
            <option key={c.key} value={c.key}>
              {c.name}
            </option>
          ))}
        </select>
      </label>
      <label className="block text-sm">
        Widget access
        <select
          aria-label="Widget access"
          className={fieldCls + ' w-full cursor-pointer'}
          value={mode}
          disabled={locked !== null}
          onChange={e => setMode(e.target.value as WidgetMode)}
        >
          {modesFor(modes, voice).map(m => (
            <option key={m} value={m}>
              {FRAME_MODE_LABELS[m]}
            </option>
          ))}
        </select>
      </label>
      <label className="block text-sm">
        Allowed parent origins, one per line
        <textarea
          className={fieldCls + ' w-full'}
          rows={2}
          placeholder="https://community.example"
          value={origins}
          disabled={locked !== null}
          onChange={e => setOrigins(e.target.value)}
        />
      </label>
      <Row gap="lg" wrap>
        <label className="cursor-pointer text-sm">
          <input
            className="cursor-pointer"
            type="checkbox"
            checked={enabled}
            disabled={locked !== null}
            onChange={e => setEnabled(e.target.checked)}
          />{' '}
          Enabled
        </label>
        {!voice && ['public_chat', 'members'].includes(mode) && (
          <label className="cursor-pointer text-sm">
            <input
              type="checkbox"
              className="cursor-pointer"
              checked={composer}
              disabled={locked !== null}
              onChange={e => setComposer(e.target.checked)}
            />{' '}
            Show chat composer
          </label>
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
                  composer,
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
            <textarea
              aria-label="Embed code"
              rows={3}
              className={fieldCls + ' w-full font-mono text-xs'}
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
              className="h-72 w-full rounded-lg border border-outline"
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
