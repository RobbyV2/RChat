'use client'

import { useState } from 'react'
import { Hash, TriangleAlert } from 'lucide-react'
import type { PlaceHead } from '../lib/place/channels'
import {
  BANNER_PRESETS,
  NAME_PRESETS,
  THEME_ON_SURFACE,
  THEME_SURFACES,
  contrastWarning,
  headerColors,
  type RoomColors,
} from '../lib/server_colors'
import { useStore } from '../lib/store'
import { ColorField } from './color_field'
import { Button } from './controls'
import { Inset, Row, Stack, Surface } from './layout'
import { ServerHeader } from './server_header'
import { FieldError, sectionCls } from './ui'

// The banner and name colors of a server or a room: a preview of its header, the two pickers and
// a contrast warning. `save` sends what changed and throws with a message when it is refused.
export function ServerColorsField({
  head,
  preview,
  saved,
  nameEditable,
  save,
}: {
  head: Omit<PlaceHead, 'banner' | 'nameColor'>
  // Names of the first text channels, under the preview.
  preview: string[]
  saved: RoomColors
  nameEditable: boolean
  save: (change: Partial<RoomColors>) => Promise<void>
}) {
  const theme = useStore(s => s.theme)
  const [banner, setBanner] = useState(saved.banner)
  const [name, setName] = useState(saved.name)
  const [seen, setSeen] = useState(saved)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  if (seen.banner !== saved.banner || seen.name !== saved.name) {
    if (banner === seen.banner) setBanner(saved.banner)
    if (name === seen.name) setName(saved.name)
    setSeen(saved)
  }
  const dirty = banner !== saved.banner || (nameEditable && name !== saved.name)
  const warning = nameEditable ? contrastWarning(banner, name) : null
  const auto = headerColors(banner, null)?.fg
  const edit = (apply: () => void) => {
    apply()
    setDone(false)
    setError(null)
  }
  return (
    <>
      <p className={sectionCls}>Appearance</p>
      <Stack gap="lg">
        <div
          aria-label="Header preview"
          role="img"
          className="w-full max-w-60 overflow-hidden rounded-2xl border border-outline-variant bg-surface-container-low"
        >
          <ServerHeader preview head={{ ...head, banner, nameColor: nameEditable ? name : null }} />
          <Surface pad="sm" gap="3xs" tone="plain" radius="none" aria-hidden>
            {preview.map(c => (
              <Inset
                key={c}
                as="span"
                row
                pad="sm"
                inset="chip"
                gap="xs"
                text="sm"
                ink="muted"
                look="rounded-lg"
              >
                <Hash size={16} className="shrink-0" />
                <span className="truncate">{c}</span>
              </Inset>
            ))}
          </Surface>
        </div>
        <Stack gap="xs">
          <span className="text-sm text-on-surface">Banner color</span>
          <ColorField
            label="Banner color"
            value={banner}
            shown={banner ?? THEME_SURFACES[theme]}
            onChange={c => edit(() => setBanner(c))}
            presets={BANNER_PRESETS}
            defaultNote="Theme color"
            resetLabel="Reset"
          />
        </Stack>
        {nameEditable && (
          <Stack gap="xs">
            <span className="text-sm text-on-surface">Name color</span>
            <ColorField
              label="Name color"
              value={name}
              shown={name ?? auto ?? THEME_ON_SURFACE[theme]}
              onChange={c => edit(() => setName(c))}
              presets={NAME_PRESETS}
              defaultNote={banner ? 'Automatic, readable on the banner' : 'Theme color'}
              resetLabel="Reset"
            />
          </Stack>
        )}
        {warning && (
          <Row as="p" role="status" gap="xs" align="start">
            <TriangleAlert size={14} className="shrink-0 text-error" aria-hidden />
            <span className="text-xs text-error">{warning}</span>
          </Row>
        )}
        <Row gap="sm" wrap>
          <Button
            variant="filled"
            size="md"
            type="button"
            disabled={!dirty || saving}
            onClick={() => {
              setSaving(true)
              setError(null)
              save({
                ...(banner !== saved.banner ? { banner } : {}),
                ...(nameEditable && name !== saved.name ? { name } : {}),
              })
                .then(
                  () => setDone(true),
                  (err: unknown) =>
                    setError(err instanceof Error ? err.message : "Couldn't save the colors.")
                )
                .finally(() => setSaving(false))
            }}
          >
            {saving ? 'Saving…' : 'Save colors'}
          </Button>
          {dirty && !saving && (
            <Button
              type="button"
              onClick={() =>
                edit(() => {
                  setBanner(saved.banner)
                  setName(saved.name)
                })
              }
            >
              Discard
            </Button>
          )}
          {done && !dirty && (
            <span role="status" className="text-xs text-on-surface">
              Colors saved.
            </span>
          )}
        </Row>
        <FieldError message={error} />
      </Stack>
    </>
  )
}
