'use client'
import { ask, sendTo, apiOriginOf } from '../../lib/asks'
import { NameArea, NameInput } from '../name'
import { useAccount } from '../../lib/client/react'
import { useId, useRef, useState, type ReactNode } from 'react'
import { ANNOUNCEMENTS } from './announcements'
import { Lock, X } from 'lucide-react'
import {
  BRAND_LINKS_MAX,
  BRAND_SUGGESTIONS_MAX,
  brandRow,
  linksError,
  linksOf,
  suggestionsError,
  suggestionsOf,
  textError,
  type BrandRow,
} from '../../lib/admin_brand'
import { locked, patchFor, sourceOf } from '../../lib/admin_config'
import { FileLock } from './source'
import { assetUrl } from '../../lib/brand'
import {
  MARK_SIZES,
  logoError,
  logoSize,
  markError,
  markRect,
  sizeError,
  type MarkSize,
} from '../../lib/brand_images'

import { useStore } from '../../lib/store'
import type { BrandAsset, BrandLink, InstanceSuggestion, SiteSettingsPatch } from '../../lib/types'
import { PageGroups, PageRow } from '../settings_page'
import { Button, IconButton, Pill, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Chips, FieldError, fieldCls } from '../ui'
import { useApplyConfig, useControl } from './config_state'
import { type Said } from '../../lib/names'
import { ops } from '../../lib/asks'
import { useAction } from '../loaded'

type TextRow = Extract<BrandRow, { kind: 'text' }>

// The image rows of the section, for its search.
export const BRAND_IMAGE_ROWS = [
  {
    id: 'brand_logo',
    label: 'Logo',
    line: 'The picture on the sign-in page and where the app shows its name.',
    keywords: ['image', 'picture'],
  },
  {
    id: 'brand_mark',
    label: 'Mark',
    line: 'The square icon in the tab and on home screens.',
    keywords: ['icon', 'favicon', 'image'],
  },
]

const labelCls = 'text-sm font-medium text-on-surface'
const lineCls = 'text-sm text-on-surface-variant'
const noteCls = 'text-xs text-on-surface-variant'

// Where a brand control's value comes from: pinned by the server config, the same as it, or
// different from it with a way to take the config's value.
function Source({ rowKey }: { rowKey: string }) {
  const control = useControl(rowKey)
  const apply = useApplyConfig()
  if (!control) return null
  switch (sourceOf(control)) {
    case 'file':
      return (
        <p data-source="file" className={noteCls}>
          <Row as="span" gap="sm">
            <FileLock />
          </Row>
        </p>
      )
    case 'none':
      return null
    case 'pinned':
      return (
        <p data-source="pinned" className={noteCls}>
          <Row as="span" gap="sm">
            <Lock size={14} aria-hidden className="shrink-0" />
            <span className="min-w-0 break-words">
              Set in the server config (<code className="font-mono">{control.env}</code>)
            </span>
          </Row>
        </p>
      )
    case 'same':
      return (
        <p data-source="same" className="text-xs">
          <Pill tone="outline">From server config</Pill>
        </p>
      )
    case 'differs':
      return (
        <p data-source="differs" className={noteCls}>
          <Row as="span" gap="sm" wrap>
            <span className="min-w-0">The server config has another value.</span>
            {patchFor(control.key, control.config ?? '') !== null && (
              <Button onClick={() => apply([control])} place="shrink-0">
                Use it
              </Button>
            )}
          </Row>
        </p>
      )
  }
}

// One line or a few lines of text, saved on its own.
function TextControl({ row }: { row: TextRow }) {
  const control = useControl(row.key)
  const updateSettings = useStore(s => s.updateSettings)
  const stored = control?.value ?? ''
  const [draft, setDraft] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const id = useId()
  const text = draft ?? stored
  const pinned = locked(control)
  const off = control === null || pinned
  const field = `${fieldCls} disabled:opacity-50`
  return (
    <Surface
      as="form"
      tone="base"
      radius="lg"
      pad="md"
      gap="xs"
      onSubmit={e => {
        e.preventDefault()
        const wrong = textError(row, text)
        setError(wrong)
        if (wrong !== null) return
        void updateSettings({ [row.key]: text } as SiteSettingsPatch).then(() => setDraft(null))
      }}
    >
      <label htmlFor={id} className={labelCls}>
        {row.label}
      </label>
      <p className={lineCls}>{row.line}</p>
      <Row gap="sm" wrap align="end">
        {row.lines ? (
          <NameArea
            id={id}
            rows={3}
            value={text}
            disabled={off}
            maxLength={row.max * 2}
            onChange={e => setDraft(e.target.value)}
            className={`${field} min-h-20 basis-full resize-y`}
          />
        ) : (
          <NameInput
            id={id}
            value={text}
            disabled={off}
            maxLength={row.max * 2}
            onChange={e => setDraft(e.target.value)}
            className={`${field} basis-40`}
          />
        )}
        <Button
          type="submit"
          variant="filled"
          size="md"
          disabled={off || text === stored}
          place="shrink-0"
        >
          Save
        </Button>
      </Row>
      <FieldError message={error} />
      {control === null && <p className={lineCls}>Loading</p>}
      <Source rowKey={row.key} />
    </Surface>
  )
}

function RemoveButton<const L extends string>({
  label,
  onClick,
}: {
  label: Said<L>
  onClick: () => void
}) {
  return <IconButton icon={X} label={label} size="lg" data-icon-only onClick={onClick} />
}

// A list that is edited as a whole and saved with one button.
function ListFrame({
  rowKey,
  dirty,
  error,
  full,
  addLabel,
  onAdd,
  onSave,
  children,
}: {
  rowKey: string
  dirty: boolean
  error: string | null
  full: boolean
  addLabel: string
  onAdd: () => void
  onSave: () => void
  children: ReactNode
}) {
  const row = brandRow(rowKey)
  const control = useControl(rowKey)
  const off = control === null || locked(control)
  return (
    <Surface
      as="form"
      tone="base"
      radius="lg"
      pad="md"
      gap="xs"
      onSubmit={e => {
        e.preventDefault()
        onSave()
      }}
    >
      <p className={labelCls}>{row?.label}</p>
      <p className={lineCls}>{row?.line}</p>
      <fieldset disabled={off} className="min-w-0 disabled:opacity-50">
        <Stack gap="sm">{children}</Stack>
      </fieldset>
      <Row gap="sm" wrap justify="between">
        <Button disabled={off || full} onClick={onAdd}>
          {addLabel}
        </Button>
        <Button type="submit" variant="filled" size="md" disabled={off || !dirty} place="shrink-0">
          Save
        </Button>
      </Row>
      <FieldError message={error} />
      {control === null && <p className={lineCls}>Loading</p>}
      <Source rowKey={rowKey} />
    </Surface>
  )
}

// One entry of a list: its fields and the button that removes it.
function Pair({ children }: { children: ReactNode }) {
  return (
    <Surface tone="high" radius="lg" pad="sm">
      <Row gap="sm" wrap>
        {children}
      </Row>
    </Surface>
  )
}

function LinksControl() {
  const control = useControl('brand_links')
  const updateSettings = useStore(s => s.updateSettings)
  const stored = linksOf(control?.value)
  const [draft, setDraft] = useState<BrandLink[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const list = draft ?? stored
  const edit = (i: number, part: Partial<BrandLink>) =>
    setDraft(list.map((l, at) => (at === i ? { ...l, ...part } : l)))
  return (
    <ListFrame
      rowKey="brand_links"
      dirty={draft !== null}
      error={error}
      full={list.length >= BRAND_LINKS_MAX}
      addLabel="Add a link"
      onAdd={() => setDraft([...list, { label: '', url: 'https://' }])}
      onSave={() => {
        const wrong = linksError(list)
        setError(wrong)
        if (wrong !== null) return
        void updateSettings({ brand_links: list }).then(() => setDraft(null))
      }}
    >
      {list.length === 0 && <p className={lineCls}>No links.</p>}
      {list.map((link, i) => (
        <Pair key={i}>
          <TextField
            basis={28}
            value={link.label}
            onChange={e => edit(i, { label: e.target.value })}
            placeholder="Label"
            label="Link label"
            labelShown={false}
          />
          <TextField
            basis={48}
            value={link.url}
            onChange={e => edit(i, { url: e.target.value })}
            placeholder="https://"
            label="Link address"
            labelShown={false}
            inputMode="url"
          />
          <RemoveButton
            label="Remove the link"
            onClick={() => setDraft(list.filter((_, at) => at !== i))}
          />
        </Pair>
      ))}
    </ListFrame>
  )
}

const MODES = [
  { value: 'add', label: "After the app's own list" },
  { value: 'replace', label: "Instead of the app's own list" },
] as const

function SuggestionsControl() {
  const control = useControl('instance_suggestions')
  const updateSettings = useStore(s => s.updateSettings)
  const stored = suggestionsOf(control?.value)
  const [draft, setDraft] = useState<ReturnType<typeof suggestionsOf> | null>(null)
  const [error, setError] = useState<string | null>(null)
  const shown = draft ?? stored
  const edit = (i: number, part: Partial<InstanceSuggestion>) =>
    setDraft({
      ...shown,
      list: shown.list.map((s, at) => (at === i ? { ...s, ...part } : s)),
    })
  return (
    <ListFrame
      rowKey="instance_suggestions"
      dirty={draft !== null}
      error={error}
      full={shown.list.length >= BRAND_SUGGESTIONS_MAX}
      addLabel="Add an instance"
      onAdd={() => setDraft({ ...shown, list: [...shown.list, { url: 'https://', label: '' }] })}
      onSave={() => {
        const wrong = suggestionsError(shown.list)
        setError(wrong)
        if (wrong !== null) return
        void updateSettings({ instance_suggestions: shown }).then(() => setDraft(null))
      }}
    >
      <Chips
        label="Where the suggestions show"
        value={shown.mode}
        options={MODES}
        onChange={mode => setDraft({ ...shown, mode })}
      />
      {shown.list.length === 0 && <p className={lineCls}>No instances.</p>}
      {shown.list.map((s, i) => (
        <Pair key={i}>
          <NameInput
            value={s.url}
            onChange={e => edit(i, { url: e.target.value })}
            placeholder="https://"
            aria-label="Instance address"
            inputMode="url"
            className={`${fieldCls} basis-48`}
          />
          <NameInput
            value={s.label}
            onChange={e => edit(i, { label: e.target.value })}
            placeholder="Label (optional)"
            aria-label="Instance label"
            className={`${fieldCls} basis-28`}
          />
          <RemoveButton
            label="Remove the instance"
            onClick={() => setDraft({ ...shown, list: shown.list.filter((_, at) => at !== i) })}
          />
        </Pair>
      ))}
    </ListFrame>
  )
}

// The picked file as a picture the browser can draw, or null when it is none.
const readImage = (file: File) => createImageBitmap(file).catch(() => null)

// A canvas of `width` by `height` as a PNG.
const pngOf = (canvas: HTMLCanvasElement) =>
  new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'))

const drawn = (width: number, height: number, paint: (ctx: CanvasRenderingContext2D) => void) => {
  const canvas = document.createElement('canvas')
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext('2d')
  if (!ctx) return Promise.resolve(null)
  ctx.imageSmoothingQuality = 'high'
  paint(ctx)
  return pngOf(canvas)
}

// The background of a maskable icon: the app's own dark surface.
const MASK_BACKGROUND = '#141218'

const markImage = (picture: ImageBitmap, size: MarkSize) =>
  drawn(size.size, size.size, ctx => {
    if (size.maskable) {
      ctx.fillStyle = MASK_BACKGROUND
      ctx.fillRect(0, 0, size.size, size.size)
    }
    const { x, y, side } = markRect(size)
    ctx.drawImage(picture, x, y, side, side)
  })

// One brand image: what is uploaded now, and the buttons that replace or remove it.
function ImageControl({
  id,
  label,
  line,
  preview,
  round,
  make,
  kinds,
}: {
  id: string
  label: string
  line: string
  // The kind whose upload is shown.
  preview: BrandAsset
  round: boolean
  // The images to upload for a picked file, or what is wrong with it.
  make: (picture: ImageBitmap) => Promise<{ kind: BrandAsset; image: Blob }[] | string>
  kinds: BrandAsset[]
}) {
  const ownerSession = useAccount()
  const path = useStore(s => s.brand?.assets[preview] ?? null)
  const setBrand = useStore(s => s.setBrand)
  const { busy, error, fail: setError, run: runAction } = useAction()
  const input = useRef<HTMLInputElement>(null)
  const run = (work: () => Promise<void>) => {
    void runAction(() => work(), { guard: ownerSession.lifetime.inSession })
  }
  const upload = (file: File) =>
    run(async () => {
      const mark = ownerSession.lifetime.sessionMark()
      const picture = await readImage(file)
      if (mark !== ownerSession.lifetime.sessionMark()) {
        picture?.close()
        return
      }
      if (!picture) return setError("That file can't be read as an image.")
      const made = await make(picture)
      picture.close()
      if (mark !== ownerSession.lifetime.sessionMark()) return
      if (typeof made === 'string') return setError(made)
      let last: unknown = null
      for (const { kind, image } of made)
        last = await ownerSession.lifetime.live(
          sendTo(ownerSession, ask.call(ops.admin_put_brand_asset, { path: { kind }, body: image }))
        )
      setBrand(last)
    })
  const remove = () =>
    run(async () => {
      for (const kind of kinds)
        await ownerSession.lifetime.live(
          sendTo(ownerSession, ask.call(ops.admin_delete_brand_asset, { path: { kind } }))
        )
      setBrand(await ownerSession.lifetime.live(sendTo(ownerSession, ask.call(ops.get_brand, {}))))
    })
  return (
    <PageRow id={id} className="bg-surface-container">
      <Surface tone="plain" pad="md" gap="xs">
        <p className={labelCls}>{label}</p>
        <p className={lineCls}>{line}</p>
        <Row gap="md" wrap>
          <Surface
            data-brand-preview={preview}
            row
            pad={round ? 'none' : 'sm'}
            inset="sides"
            tone="highest"
            radius={round ? 'xl' : 'lg'}
            justify="center"
            look={round ? 'h-16 w-16 min-w-16' : 'h-16 min-w-16'}
            place="max-w-full shrink-0 overflow-hidden"
          >
            {path === null ? (
              <span className="text-xs text-on-surface-variant">None</span>
            ) : (
              <img
                src={assetUrl(apiOriginOf(ownerSession), path)}
                alt={`${label} uploaded now`}
                className={round ? 'h-16 w-16 object-cover' : 'max-h-12 w-auto max-w-48'}
              />
            )}
          </Surface>
          <input
            ref={input}
            type="file"
            accept="image/png,image/jpeg,image/webp"
            aria-label={`${label} file`}
            className="hidden"
            onChange={e => {
              const file = e.target.files?.[0]
              e.target.value = ''
              if (file) upload(file)
            }}
          />
          <Button variant="filled" size="md" disabled={busy} onClick={() => input.current?.click()}>
            {busy ? 'Working' : path === null ? 'Upload' : 'Replace'}
          </Button>
          {path !== null && (
            <Button variant="danger" disabled={busy} onClick={remove}>
              Remove
            </Button>
          )}
        </Row>
        <FieldError message={error} />
      </Surface>
    </PageRow>
  )
}

const makeLogo = async (picture: ImageBitmap) => {
  const wrong = logoError(picture.width, picture.height)
  if (wrong !== null) return wrong
  const { width, height } = logoSize(picture.width, picture.height)
  const image = await drawn(width, height, ctx => ctx.drawImage(picture, 0, 0, width, height))
  if (!image) return "That file can't be read as an image."
  return sizeError(image.size) ?? [{ kind: 'logo' as const, image }]
}

const makeMark = async (picture: ImageBitmap) => {
  const wrong = markError(picture.width, picture.height)
  if (wrong !== null) return wrong
  const made: { kind: BrandAsset; image: Blob }[] = []
  for (const size of MARK_SIZES) {
    const image = await markImage(picture, size)
    if (!image) return "That file can't be read as an image."
    const big = sizeError(image.size)
    if (big !== null) return big
    made.push({ kind: size.kind, image })
  }
  return made
}

const text = (key: string): TextRow => {
  const row = brandRow(key)
  if (row?.kind !== 'text') throw new Error(`${key} is not a text`)
  return row
}

// The names, pictures and texts of the instance and of the app it serves.
export function BrandingSection() {
  return (
    <PageGroups
      groups={[
        {
          label: 'Names',
          body: ['instance_name', 'app_name', 'app_short_name'].map(key => (
            <PageRow key={key} id={key}>
              <TextControl row={text(key)} />
            </PageRow>
          )),
        },
        {
          label: 'Pictures',
          body: (
            <>
              <ImageControl
                id="brand_logo"
                label="Logo"
                line="A picture up to 2048 by 1024 pixels. Larger ones are scaled down."
                preview="logo"
                round={false}
                make={makeLogo}
                kinds={['logo']}
              />
              <ImageControl
                id="brand_mark"
                label="Mark"
                line="A square picture of 512 pixels or more. It becomes the icon in the tab and on home screens."
                preview="mark-192"
                round
                make={makeMark}
                kinds={MARK_SIZES.map(m => m.kind)}
              />
              <p className="text-xs text-on-surface-variant">
                The page title and the installed app follow the brand when the server serves the app
                too.
              </p>
            </>
          ),
        },
        {
          label: 'Texts',
          body: (
            <>
              {['brand_about', 'login_note'].map(key => (
                <PageRow key={key} id={key}>
                  <TextControl row={text(key)} />
                </PageRow>
              ))}
              <PageRow id="brand_links">
                <LinksControl />
              </PageRow>
            </>
          ),
        },
        ANNOUNCEMENTS,
        {
          label: 'Other instances',
          body: (
            <PageRow id="instance_suggestions">
              <SuggestionsControl />
            </PageRow>
          ),
        },
      ]}
    />
  )
}
