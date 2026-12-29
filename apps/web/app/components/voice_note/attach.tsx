'use client'

import {
  CalendarClock,
  ChartColumn,
  FileText,
  Image,
  Mic,
  PanelTop,
  Paperclip,
  Plus,
  Smile,
} from 'lucide-react'
import { useLayoutEffect, useRef, useState, type RefObject } from 'react'
import { longPress } from '../context_menu'
import { IconButton, ListRow } from '../controls'
import { Inset, Stack } from '../layout'
import type { AttachmentActions, SnippetAccess } from '../snippet_context'
import { Anchored } from '../ui'
import { VoiceRecorder } from './recorder'

// Each of these opens outside the Add menu. The composer owns the draft and
// keeps the picker, poll, embed editor and scheduling controls mounted.
export interface ExtraTools {
  poll?: () => void
  embed?: { add(): void; full: boolean }
  emoji?: (anchor: HTMLElement) => void
  gifs?: (anchor: HTMLElement) => void
  later?: () => void
}

export function AttachmentChoices({
  attach,
  record,
  close,
  tools,
  anchor,
  snippets,
}: Partial<AttachmentActions> & {
  close(): void
  tools?: ExtraTools
  anchor?: RefObject<HTMLButtonElement | null>
  snippets?: () => void
}) {
  const { emoji, gifs, poll, embed, later } = tools ?? {}
  const choose = (action: () => void) => {
    close()
    action()
  }
  const expression = (open: (anchor: HTMLElement) => void) => {
    const el = anchor?.current
    if (el) choose(() => open(el))
  }
  return (
    <Stack gap="3xs">
      {attach && (
        <ListRow label="Attach files" wrap icon={Paperclip} onClick={() => choose(attach)} />
      )}
      {record && (
        <ListRow
          label="Record voice message"
          wrap
          icon={Mic}
          aria-haspopup="dialog"
          onClick={() => choose(record)}
        />
      )}
      {emoji && (
        <ListRow
          label="Emoji"
          wrap
          icon={Smile}
          aria-haspopup="dialog"
          onClick={() => expression(emoji)}
        />
      )}
      {gifs && (
        <ListRow
          label="GIFs"
          wrap
          icon={Image}
          aria-haspopup="dialog"
          onClick={() => expression(gifs)}
        />
      )}
      {poll && (
        <ListRow
          label="Create poll"
          wrap
          icon={ChartColumn}
          aria-haspopup="dialog"
          onClick={() => choose(poll)}
        />
      )}
      {embed && (
        <ListRow
          label="Create embed"
          wrap
          icon={PanelTop}
          disabled={embed.full}
          aria-haspopup="dialog"
          onClick={() => choose(embed.add)}
        />
      )}
      {later && (
        <ListRow
          label="Send later"
          wrap
          icon={CalendarClock}
          aria-haspopup="menu"
          onClick={() => choose(later)}
        />
      )}
      {snippets && (
        <ListRow
          label="Snippets"
          wrap
          icon={FileText}
          aria-haspopup="dialog"
          onClick={() => choose(snippets)}
        />
      )}
    </Stack>
  )
}

type Fit = 'all' | 'compact' | 'menu'

// Keep ten rem for ordinary typing before moving secondary tools under Add.
// Only move the microphone too if there would be less than six rem left.
// The minimum in physical pixels matters when app zoom is below 100%.
export function composerFit(
  width: number,
  gap: number,
  fixed: readonly number[],
  extra: number,
  button: number,
  rem: number,
  mic: boolean
): Fit {
  const room = width - fixed.reduce((sum, n) => sum + n + gap, 0)
  const input = room - (mic ? button + gap : 0)
  if (mic && input < Math.max(96, 6 * rem)) return 'menu'
  return extra && input < Math.max(160, 10 * rem) + extra * (button + gap) ? 'compact' : 'all'
}

// Measure the pane rather than the viewport. Hidden secondary buttons are
// counted at the size of the Add button, so changing the fit can't undo it.
function useToolFit(button: RefObject<HTMLButtonElement | null>, mic: boolean) {
  const [fit, setFit] = useState<Fit>('all')
  useLayoutEffect(() => {
    const plus = button.current
    const row = plus?.closest<HTMLElement>('[data-composer-input-row], [data-remote-controls]')
    if (!row || !plus) return
    const tools = row.querySelector('[data-composer-tools]')
    const field = row.querySelector<HTMLTextAreaElement>('textarea[data-composer]')
    const measure = () => {
      const gap = parseFloat(getComputedStyle(row).columnGap) || 0
      let available = row.clientWidth
      const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
      const unit =
        plus.offsetWidth || row.querySelector<HTMLElement>('[data-send-button]')?.offsetWidth || 44
      const fixed = [unit]
      if (tools) {
        // At high zoom even one text line can be taller than a touch control.
        // Align to the last line only after the field has actually wrapped.
        if (field) {
          const style = getComputedStyle(field)
          available -= parseFloat(style.paddingLeft) + parseFloat(style.paddingRight)
          const oneLine =
            parseFloat(style.lineHeight) +
            parseFloat(style.paddingTop) +
            parseFloat(style.paddingBottom)
          row.toggleAttribute('data-multiline', field.clientHeight > oneLine + 1)
        }
        for (const el of row.querySelectorAll<HTMLElement>(
          '[data-dm-lock], [data-dm-timer], [data-send-button], [data-draft-count]'
        )) {
          if (el.offsetWidth) fixed.push(el.offsetWidth)
        }
      } else {
        for (const el of row.querySelectorAll('button')) {
          if (el !== plus && !el.hasAttribute('data-record-voice') && el.offsetWidth)
            fixed.push(el.offsetWidth)
        }
      }
      const extra = tools
        ? row.querySelectorAll(
            '[data-create-poll], [data-create-embed], [data-expression-picker], [data-send-later]'
          ).length
        : 0
      setFit(composerFit(available, gap, fixed, extra, unit, rem, mic))
    }
    const sizes = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null
    const watch = () => {
      sizes?.disconnect()
      sizes?.observe(row)
      for (const el of row.querySelectorAll('button, [data-dm-lock], [data-draft-count], textarea'))
        sizes?.observe(el)
      measure()
    }
    watch()
    const changes = typeof MutationObserver === 'function' ? new MutationObserver(watch) : null
    changes?.observe(row, { childList: true, subtree: true })
    if (!sizes) window.addEventListener('resize', measure)
    return () => {
      changes?.disconnect()
      sizes?.disconnect()
      row.removeAttribute('data-multiline')
      window.removeEventListener('resize', measure)
    }
  }, [button, mic])
  return fit
}

interface Props {
  many?: boolean
  remote?: boolean
  snippets?: SnippetAccess | null
  disabled?: boolean
  filesOff?: boolean
  disabledReason?: string
  tools?: ExtraTools
  canRecord: boolean
  maxBytes?: number
  select(files: File[]): void
  recorded(file: File): void
}

// The recorder outlives both attachment pickers. A picker that stays open
// while permissions change can only call the current, enabled microphone.
export function FileAndVoiceButton(props: Props) {
  return (
    <VoiceRecorder
      maxBytes={props.maxBytes}
      disabled={props.disabled || !props.canRecord}
      onRecorded={props.recorded}
      trigger={(start, blocked) => <Choices {...props} record={blocked ? undefined : start} />}
    />
  )
}

function Choices({
  many,
  remote,
  snippets,
  disabled,
  filesOff,
  disabledReason,
  tools,
  select,
  record,
}: Props & { record?: () => void }) {
  const input = useRef<HTMLInputElement>(null)
  const plus = useRef<HTMLButtonElement>(null)
  const latest = useRef(record)
  const [picking, setPicking] = useState(false)
  const fit = useToolFit(plus, !!record)
  useLayoutEffect(() => {
    if (fit === 'all' || disabled) setPicking(false)
  }, [fit, disabled])
  useLayoutEffect(() => {
    latest.current = record
    return () => {
      latest.current = undefined
    }
  }, [record])
  const attach = filesOff ? undefined : () => input.current?.click()
  const compact = fit !== 'all'
  const open = () => {
    if (compact) setPicking(o => !o)
    else if (snippets)
      snippets.open(attach && { attach, record: record ? () => latest.current?.() : undefined })
    else attach?.()
  }
  const menu = compact || !!snippets
  const inactive = !menu && !attach
  return (
    <>
      <IconButton
        ref={plus}
        icon={remote ? Paperclip : Plus}
        label={
          compact || (snippets && attach)
            ? 'Add to message'
            : snippets
              ? 'Snippets'
              : inactive
                ? 'File attachments are off for your account.'
                : many
                  ? 'Attach files'
                  : 'Attach a file'
        }
        data-more-actions={compact ? '' : undefined}
        place={inactive && !disabledReason ? 'hidden' : undefined}
        onClick={open}
        disabled={disabled || inactive}
        aria-haspopup={menu ? 'dialog' : undefined}
        aria-expanded={compact ? picking : undefined}
        {...(menu ? longPress(open) : {})}
      />
      {record && fit !== 'menu' && (
        <IconButton
          data-record-voice
          icon={Mic}
          label="Record voice message"
          aria-haspopup="dialog"
          onClick={record}
        />
      )}
      {attach && (
        <input
          ref={input}
          type="file"
          multiple={many}
          data-file-input
          className="hidden"
          disabled={disabled}
          onChange={e => {
            const files = Array.from(e.target.files ?? [])
            if (files.length) select(files)
            e.target.value = ''
          }}
        />
      )}
      {picking && !disabled && (
        <Anchored
          anchor={{ el: plus, side: 'top' }}
          label="Add to message"
          onClose={() => setPicking(false)}
          raised
          isolated
        >
          <Inset pad="sm">
            <AttachmentChoices
              attach={attach}
              record={record}
              tools={tools}
              anchor={plus}
              snippets={snippets ? () => snippets.open() : undefined}
              close={() => setPicking(false)}
            />
          </Inset>
        </Anchored>
      )}
    </>
  )
}
