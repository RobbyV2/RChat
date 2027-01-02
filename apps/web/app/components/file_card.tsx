'use client'
import { tooltipText } from '../lib/controls'
import { OverflowTip } from './tooltip'

import { useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import {
  Download,
  File,
  FileArchive,
  FileCode,
  FileHeadphone,
  FileImage,
  FilePlay,
  FileSpreadsheet,
  FileText,
  FileType,
  Presentation,
  X,
  type LucideIcon,
} from 'lucide-react'
import { openActionMenu } from '../lib/actions/menu'
import { fmtSize } from '../lib/bytes'
import { useAccount } from '../lib/client/react'
import {
  EXTRAS,
  cardMenu,
  expiryLabel,
  expiryTitle,
  fileTarget,
  pct,
  primaryText,
  splitShown,
  type FileExtra,
  type FileKind,
  type FileMenu,
  type FileMenuOwn,
} from '../lib/file_card'
import { useMask } from '../lib/store'
import { longPress } from './context_menu'
import { RowSelecting } from './selection'
import { useLiveNow } from './timestamp'
import { MaskedText, MaskedTogether } from './ui'
import { Row, Surface } from './layout'
import { time } from '../lib/platform/time'
import { IconButton, IconLink } from './controls'
import { notAName } from '../lib/names'

const ICONS: Record<FileKind, LucideIcon> = {
  archive: FileArchive,
  document: FileText,
  spreadsheet: FileSpreadsheet,
  slides: Presentation,
  audio: FileHeadphone,
  video: FilePlay,
  code: FileCode,
  text: FileType,
  image: FileImage,
  generic: File,
}

// The square button: a link (`href`) or a button. `hint`: words after the name in its title.
export interface FilePrimary {
  label: 'Download' | 'Save'
  onClick?: () => void
  href?: string
  download?: string
  disabled?: boolean
  hint?: string
}

interface CardProps {
  // The name as sent; `own` and `fileMask` pick how the viewer's filter shows it.
  name: string
  kind: FileKind
  size: number | null
  // After the size, such as a duration.
  detail?: string
  progress: { got: number; total: number } | null
  // None for a file on its way up, which has nothing to download yet.
  primary: FilePrimary | null
  // Turns the button into Cancel while a download runs.
  onCancel?: () => void
  // What the file does while it moves away from this device ("Uploading"): the bar and the
  // cancel button say so. A file that comes in is "Downloading".
  leaving?: string
  // Buttons before the primary one, hidden while a download runs; the menu has them too.
  extra?: FileExtra[]
  // Above the row, such as a thumbnail.
  preview?: ReactNode
  // The P2P look.
  dashed?: boolean
  dim?: boolean
  data?: Record<`data-${string}`, string>
  // Inside the card, under the row.
  children?: ReactNode
  // Under the card.
  footer?: ReactNode
}

export interface FileCardProps extends CardProps {
  primary: FilePrimary
  own: boolean
  fileMask: boolean
  // What the menu may do besides the card's buttons: start a download (null while none may),
  // copy the instance's address of a file it hosts, and remove the attachment.
  menu: FileMenuOwn
}
const cardBox = 'msg-part w-md max-w-full min-w-0'
const cardAction = { size: 'lg', shape: 'square' } as const

// A file in a message, hosted or P2P: its kind, name, size and a download button, with a menu
// on right-click and long-press that acts on the card as it is when a row runs. In a row in
// selection mode those open the row's menu instead.
export function FileCard({ own, fileMask, menu, ...card }: FileCardProps) {
  const shown = useMask(own, fileMask)(card.name)
  const open = useFileMenu(cardMenu(shown, { ...card, menu }))
  return <FileCardBody {...card} shown={shown} open={open} />
}

// Opens the menu of a card or video that is `current` now, its rows reading it as it is when
// they run; null in a row in selection mode, whose menu takes right-click and long-press.
export function useFileMenu(current: FileMenu): ((x: number, y: number) => void) | null {
  const acct = useAccount()
  const selecting = useContext(RowSelecting)
  const live = useRef<FileMenu | null>(current)
  useEffect(() => {
    live.current = current
    return () => {
      live.current = null
    }
  })
  const [target] = useState(() => fileTarget(() => live.current))
  return selecting ? null : (x, y) => openActionMenu(x, y, target, undefined, acct)
}

// A note places its download alongside the other player controls.
export function FileDownload({
  primary,
  shown,
  compact = false,
}: {
  primary: FilePrimary
  shown: string
  compact?: boolean
}) {
  const { label, title } = primaryText(primary.label, shown, primary.hint)
  const look = compact ? ({ size: 'lg' } as const) : ({ ...cardAction, tone: 'filled' } as const)
  return primary.href !== undefined ? (
    <IconLink
      href={primary.href}
      download={primary.download}
      icon={Download}
      label={label}
      tooltip={title}
      {...look}
    />
  ) : (
    <IconButton
      icon={Download}
      label={label}
      tooltip={title}
      onClick={primary.onClick}
      disabled={primary.disabled}
      {...look}
    />
  )
}

// The card for `shown`, the name as the filter shows it (as long as `name`). `open`: its menu,
// none when right-click and long-press belong to the row.
export function FileCardBody({
  name,
  shown,
  kind,
  size,
  detail,
  progress,
  primary,
  onCancel,
  leaving,
  extra,
  preview,
  dashed = false,
  dim = false,
  data,
  open,
  children,
  footer,
}: CardProps & { shown: string; open: ((x: number, y: number) => void) | null }) {
  const [base, shownBase, ext, shownExt] = splitShown(name, shown)
  const Icon = ICONS[kind]
  const percent = progress ? pct(progress) : null
  const sizeLine = [size !== null ? fmtSize(size) : '', detail ?? ''].join('')
  const moving = leaving ?? 'Downloading'
  const actions = progress ? undefined : extra
  const button =
    onCancel && (progress || leaving) ? (
      <IconButton
        icon={X}
        label={notAName(leaving ? 'Cancel upload' : 'Cancel download')}
        onClick={onCancel}
        tone="tonal"
        {...cardAction}
      />
    ) : (
      primary && <FileDownload primary={primary} shown={shown} />
    )
  return (
    <div
      {...(open ? longPress(open) : {})}
      {...data}
      data-file-card=""
      className={dim ? `${cardBox} opacity-60` : cardBox}
    >
      <Surface
        pad="sm"
        tone="base"
        look={`border ${dashed ? 'border-dashed border-tertiary/60' : 'border-outline-variant'}`}
        place="min-w-0"
      >
        {preview}
        <Row gap="sm" lineGap="2xs" wrap>
          <Row gap="sm" place="grow basis-36">
            <span className="flex size-11 shrink-0 items-center justify-center rounded-lg bg-surface-container-highest text-on-surface-variant">
              <Icon size={24} aria-hidden />
            </span>
            <div className="min-w-0 flex-1">
              <MaskedTogether word={`file:${name}`}>
                <OverflowTip content={shown}>
                  <div className="flex min-w-0 text-sm leading-5">
                    <span data-tip-text="" className="truncate font-semibold text-on-surface">
                      <MaskedText text={base} shown={shownBase} />
                    </span>
                    {ext && (
                      <span
                        data-file-ext=""
                        className="max-w-full shrink-0 truncate text-on-surface-variant"
                      >
                        <MaskedText text={ext} shown={shownExt} />
                      </span>
                    )}
                  </div>
                </OverflowTip>
              </MaskedTogether>
              {(percent !== null || sizeLine) && (
                <div className="text-xs wrap-anywhere text-on-surface-variant tabular-nums">
                  {percent !== null ? `${moving} ${percent}%` : sizeLine}
                </div>
              )}
            </div>
          </Row>
          {(actions?.length || button) && (
            <Row gap="2xs" justify="end" wrap place="ml-auto">
              {actions?.map(x => {
                const { label: extraLabel, icon: ExtraIcon } = EXTRAS[x.kind]
                return (
                  <IconButton
                    icon={ExtraIcon}
                    label={notAName(extraLabel)}
                    tooltip={notAName(x.hint ? `${extraLabel} ${x.hint}` : extraLabel)}
                    aria-haspopup={x.kind === 'transcript' ? 'dialog' : undefined}
                    key={x.kind}
                    onClick={x.run}
                    tone="tonal"
                    {...cardAction}
                  />
                )
              })}
              {button}
            </Row>
          )}
        </Row>
        {percent !== null && (
          <div
            role="progressbar"
            aria-label={`${moving} ${shown}`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={percent}
            className="msg-part-loose h-1 w-full overflow-hidden rounded-full bg-surface-container-highest"
          >
            <div className="h-full rounded-full bg-primary" style={{ width: `${percent}%` }} />
          </div>
        )}
        {children}
      </Surface>
      {footer}
    </div>
  )
}

// When an uploaded file expires, under its card, kept current by the shared clock.
export function ExpiryLine({ at }: { at: number }) {
  useLiveNow(at * 1000)
  return (
    <p {...tooltipText(expiryTitle(at))} className="msg-part text-xs text-on-surface-variant">
      {expiryLabel(at, Math.floor(time().now() / 1000))}
    </p>
  )
}
