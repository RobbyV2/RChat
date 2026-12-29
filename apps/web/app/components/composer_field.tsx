'use client'

import { composerTextLook } from '../lib/controls'
import {
  useEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type ReactNode,
  type Ref,
  type RefObject,
} from 'react'
import { Link2, Link2Off, Smile } from 'lucide-react'
import { spliceText } from '../lib/autocomplete'
import { background } from '../lib/api_errors'
import { useAccount, useStore } from '../lib/client/react'
import { pickerTab, type PickerTab } from '../lib/display'
import { useDisplay } from '../lib/display_store'
import { loadEmojiData } from '../lib/emoji'
import { composing, sendKey } from '../lib/keys'
import type { GifLink } from '../lib/online_gif'
import type { ComposerDraft } from '../lib/scheduled'
import {
  attachDraftGif,
  attachDraftText,
  gateOpen,
  hasAttachmentSlot,
  type Compose,
  type FilesState,
} from '../lib/place/composer'
import { useLive, usePlace } from '../lib/place/react'
import { SendMilestone } from './fx/fun_moments'
import { charCount, counterFrom } from '../lib/rules'
import { clock } from '../lib/slowmode'
import { sedInDraft } from '../lib/sed'
import { longPress, useMedia } from './context_menu'
import { Button, IconButton } from './controls'
import { SendButton, openLaterMenu, useSendLater } from './scheduled'
import type { ExtraTools } from './voice_note/attach'
import { EmojiPicker, SHEET_QUERY } from './emoji_picker'
import { FormatToolbar, useFormatting } from './format_toolbar'
import { useTextAssist } from './text_assist'
import { Inset, Row } from './layout'
import { ComposerFrame } from './composer_frame'
import { ComposerEmbeds, EmbedButton } from './embed_builder'
import { EmbedsPreview } from './markdown_message'
import { EMBEDS_MAX } from '../lib/rich_embeds'
import { embedAsks } from '../lib/place/embed_ask'
import { time } from '../lib/platform/time'
import { type Label } from '../lib/names'

// Whether `text` can be sent as far as its size goes.
export const fits = (compose: Compose, text: string, max: number) =>
  charCount(text) <= max && !compose.oversize(text)

// The field a message is written in, whichever place it goes to: the text with its completions
// and formatting, the emoji picker, the character counter and the send button. What is sent, and
// what else can be added to it (`tools`), is the caller's.
// Gives `field` the focus each time its list's composer is asked to take it (a reply started, an
// edit left).
export function useFocusAsks(compose: Compose, field: RefObject<HTMLTextAreaElement | null>) {
  const { focus } = useLive(compose.state)
  const seen = useRef(focus)
  useEffect(() => {
    if (focus === seen.current) return
    seen.current = focus
    if (focus > 0) field.current?.focus()
  }, [focus, field])
}

interface ConvertedText {
  key: string
  file: File
  content: string
  draft: string
  start: number
  end: number
}

interface OpenPicker {
  key: string
  compose: Compose
  session: AbortSignal
  text: string
  instant: boolean
  library: FilesState['library']
  online: boolean
  tab: PickerTab
  anchor: HTMLElement
}

export function ComposerField({
  compose,
  listKey,
  placeholder,
  slowLeft,
  blocked = false,
  bar,
  forwardButton,
  tools,
  inputRef: givenRef,
  inputProps,
  later,
  onSend,
  onPaste,
  embedsAsked = false,
}: {
  compose: Compose
  // The list whose people and messages the completions draw on.
  listKey: string | null
  placeholder: Label
  // Seconds until slow mode lets the next message through.
  slowLeft: number
  // Sending is held back for a reason the caller shows.
  blocked?: boolean
  // What sits on top of the field (the reply or forward being written).
  bar: ReactNode
  forwardButton?: RefObject<HTMLButtonElement | null>
  tools?: (extra: ExtraTools) => ReactNode
  inputRef?: Ref<HTMLTextAreaElement>
  inputProps?: Record<`data-${string}`, string>
  // The draft as Send later reads it when one of its rows runs.
  later: () => ComposerDraft | null
  onSend: () => void
  // Takes what was pasted; true when it took files and the text paste should not happen.
  onPaste?: (e: ClipboardEvent<HTMLTextAreaElement>) => boolean
  // Opens the embed builder when the palette asks for one (the main list's field).
  embedsAsked?: boolean
}) {
  const { key, text, max, replying, peer } = useLive(compose.state)
  const cards = useLive(compose.embeds)
  const linkCards = useLive(compose.previews)
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const choice = useDisplay(s => s.display.picker)
  const sendButton = useDisplay(s => s.display.sendButton)
  const files = useLive(compose.files)
  const [converted, setConverted] = useState<ConvertedText | null>(null)
  const heldText =
    converted?.key === key && files.held.some(f => f.file === converted.file) ? converted : null
  useEffect(() => {
    if (converted && !heldText) setConverted(null)
  }, [converted, heldText])
  const [builder, setBuilder] = useState<number | 'new' | null>(null)
  const asked = useLive(embedAsks)
  const seenAsk = useRef(asked)
  useEffect(() => {
    if (asked === seenAsk.current) return
    seenAsk.current = asked
    if (embedsAsked && cards.can && cards.held.length < EMBEDS_MAX) setBuilder('new')
  }, [asked, embedsAsked, cards])
  const sheet = useMedia(SHEET_QUERY)
  const [focused, setFocused] = useState(false)
  const [picker, setPicker] = useState<OpenPicker | null>(null)
  const pickerButton = useRef<HTMLButtonElement>(null)
  const pickedText = useRef(false)
  const ownRef = useRef<HTMLTextAreaElement>(null)
  const sel = useRef({ start: 0, end: 0 })
  const sendLater = useSendLater(later, compose, key)
  const place = usePlace()
  const scheduling = useLive(compose.later).stop === null
  const library = files.library
  const gifs = !!library || cards.gifs
  const forwarding = useStore(s => !!s.forwardClip)
  const siteAdmin = useStore(s => s.me?.is_site_admin === true)
  const writing = !!(text.trim() || files.held.length || cards.held.length || forwarding)
  const canSendGif = !writing && !replying && !blocked && slowLeft <= 0
  const shortcut = pickerTab(choice, gifs, writing)
  const pickerOpen =
    picker !== null &&
    shortcut !== null &&
    picker.key === key &&
    picker.text === text &&
    picker.compose === compose &&
    picker.session === session &&
    !session.aborted &&
    picker.library === library &&
    picker.online === cards.gifs
  const tab = pickerOpen ? picker.tab : shortcut
  useEffect(() => {
    if (picker && !pickerOpen) setPicker(null)
    else if (picker?.instant && !canSendGif) setPicker({ ...picker, instant: false })
  }, [picker, pickerOpen, canSendGif])
  const setInput = (el: HTMLTextAreaElement | null) => {
    ownRef.current = el
    if (typeof givenRef === 'function') givenRef(el)
    else if (givenRef) givenRef.current = el
  }

  useFocusAsks(compose, ownRef)
  const typingNow = focused && text.trim() !== ''
  useEffect(() => {
    if (key !== null) compose.typing(key, typingNow)
  }, [compose, key, typingNow, text])
  useEffect(() => {
    if (key === null) return
    return () => compose.typing(key, false)
  }, [compose, key])

  const assist = useTextAssist({
    listKey,
    text,
    getText: compose.getText,
    setText: compose.setText,
    inputRef: ownRef,
    paused: pickerOpen,
    maxHeight: 160,
  })
  const { trackCaret } = assist
  const formatting = useFormatting({
    inputRef: ownRef,
    getText: compose.getText,
    setText: compose.setText,
  })

  const openPicker = (secondary: boolean, anchor: HTMLElement | null = pickerButton.current) => {
    if (!anchor || key === null || tab === null || session.aborted) return
    const next = secondary && gifs ? (tab === 'emoji' ? 'gifs' : 'emoji') : tab
    if (pickerOpen) return setPicker(next === picker.tab ? null : { ...picker, tab: next })
    const el = ownRef.current
    if (el) sel.current = { start: el.selectionStart, end: el.selectionEnd }
    pickedText.current = false
    setPicker({
      key,
      tab: next,
      compose,
      session,
      library,
      online: cards.gifs,
      anchor,
      text,
      instant: canSendGif,
    })
  }
  const insertPicked = (picked: string) => {
    const current = compose.state.get()
    if (!picker || session.aborted || current.key !== key || current.text !== picker.text)
      return false
    const cur = current.text
    const start = Math.min(sel.current.start, cur.length)
    const end = Math.min(Math.max(sel.current.end, start), cur.length)
    const at = start + picked.length
    sel.current = { start: at, end: at }
    pickedText.current = true
    const next = spliceText(cur, start, end, picked)
    setPicker({ ...picker, text: next, instant: false })
    compose.setText(next)
    return true
  }
  // An open picker can lose immediate delivery, but removing a file or a reply
  // must never turn a link insertion into an unexpected send.
  const instant = canSendGif && picker?.instant === true
  const pickOnline = (url: GifLink) => {
    const current = compose.state.get()
    const embeds = compose.embeds.get()
    if (
      !picker ||
      session.aborted ||
      current.key !== key ||
      current.text !== picker.text ||
      !embeds.gifs
    )
      return false
    if (!gateOpen(compose.gate.get(), account.time.now())) return false
    if (
      instant &&
      !current.replying &&
      !current.text.trim() &&
      !embeds.held.length &&
      !compose.files.get().held.length &&
      !account.store.getState().forwardClip
    ) {
      compose.setText(url)
      onSend()
      return true
    }
    return insertPicked(current.text.trim() ? ` ${url} ` : url)
  }
  const closePicker = (picked = false) => {
    setPicker(null)
    if (!picked && !pickedText.current) return
    const field = ownRef.current
    const selection = sel.current
    const draft = compose.getText()
    time().frame(() => {
      // An immediate send or a file pick can close before the next keystroke.
      // Never move the caret back into a draft edited after this picker closed.
      const active = document.activeElement
      if (
        !field ||
        field !== ownRef.current ||
        session.aborted ||
        compose.state.get().key !== key ||
        compose.getText() !== draft ||
        field.value !== draft ||
        sel.current !== selection
      )
        return
      if (active && active !== document.body && active !== field && active !== picker?.anchor)
        return
      if (!sheet && picked) field.focus({ preventScroll: true })
      field.setSelectionRange(selection.start, selection.end)
      if (field === document.activeElement) trackCaret(field)
    })
  }
  const configureGif =
    siteAdmin && place !== null && (place.kind === 'hostedServer' || place.kind === 'hostedDm')
      ? () => {
          closePicker()
          account.store.getState().openAdmin('features', null, 'gifs')
        }
      : undefined

  const convertText = (content: string, pasted: boolean) => {
    const field = ownRef.current
    if (!field || key === null || compose.state.get().key !== key || fits(compose, content, max))
      return false
    const draft = compose.getText()
    const file = attachDraftText(compose, content)
    if (!file) return false
    setConverted({
      key,
      file,
      content,
      draft: pasted ? draft : '',
      start: pasted ? field.selectionStart : 0,
      end: pasted ? field.selectionEnd : 0,
    })
    if (!pasted) compose.setText('')
    return true
  }

  const undoTextFile = () => {
    const field = ownRef.current
    if (!field || !heldText || compose.state.get().key !== heldText.key) return
    const held = compose.files.get().held.find(f => f.file === heldText.file)
    if (!held) return
    const draft = compose.getText()
    // Keep any typing done after conversion. A selection in the original draft still
    // receives the paste exactly as it would have in the textarea.
    const unchanged = draft === heldText.draft
    const start = unchanged ? heldText.start : field.selectionStart
    const end = unchanged ? heldText.end : start
    compose.detach(held.id)
    compose.setText(spliceText(draft, start, end, heldText.content))
    setConverted(null)
    const caret = start + heldText.content.length
    time().frame(() => {
      if (ownRef.current !== field || compose.state.get().key !== heldText.key) return
      const active = field.ownerDocument.activeElement
      if (active && active !== field && active !== field.ownerDocument.body) return
      field.focus({ preventScroll: true })
      field.setSelectionRange(caret, caret)
    })
  }

  const forwardOnly =
    !!forwardButton && !text.trim() && !files.held.length && !(cards.can && cards.held.length)
  const count = charCount(text)
  const tooLong = !fits(compose, text, max)
  const offerFile = tooLong && hasAttachmentSlot(files)
  const waiting =
    slowLeft > 0 && !sedInDraft(text, files.held.length > 0, cards.can && cards.held.length > 0)
  const limit = `Messages can be up to ${max} characters`
  const counter = (count > counterFrom(max) || tooLong) && (
    <span
      data-draft-count=""
      data-too-long={tooLong ? '' : undefined}
      title={
        count > max || !tooLong
          ? limit
          : 'This message takes too much space. Use fewer special characters.'
      }
      className={`shrink-0 self-center text-xs tabular-nums ${tooLong ? 'font-medium text-error' : 'text-on-surface-variant'}`}
    >
      {count > max || !tooLong ? max - count : 'Too long'}
    </span>
  )
  return (
    <>
      {pickerOpen && (
        <EmojiPicker
          anchor={picker.anchor}
          onPick={insertPicked}
          onClose={() => closePicker()}
          onPicked={() => closePicker(true)}
          tabs={
            gifs
              ? {
                  selected: picker.tab,
                  select: tab => setPicker({ ...picker, tab }),
                  local: library && {
                    library,
                    attach: hasAttachmentSlot(files)
                      ? (id, live) =>
                          attachDraftGif(
                            compose,
                            picker.key,
                            library,
                            id,
                            () => live() && compose.getText() === picker.text
                          )
                      : null,
                  },
                  online: cards.gifs ? { instant, pick: pickOnline } : null,
                  configure: configureGif,
                }
              : undefined
          }
        />
      )}
      {linkCards.chip !== null && (
        <Row
          gap="xs"
          data-composer-preview={linkCards.chip}
          // The caret and the phone keyboard stay in the field.
          onMouseDown={e => e.preventDefault()}
        >
          {linkCards.chip === 'remove' ? (
            <Button
              icon={Link2Off}
              title="Send this message without a link preview"
              onClick={compose.togglePreview}
            >
              Remove preview
            </Button>
          ) : peer ? (
            <Button
              icon={Link2}
              aria-busy={linkCards.busy || undefined}
              title="Add a preview of the link. Your site learns the link to build it."
              onClick={compose.togglePreview}
            >
              {linkCards.busy ? 'Adding preview' : 'Add preview'}
            </Button>
          ) : (
            <Button
              icon={Link2}
              title="Send this message with a link preview"
              onClick={compose.togglePreview}
            >
              Add preview
            </Button>
          )}
        </Row>
      )}
      {cards.can && (
        <ComposerEmbeds
          list={cards.held}
          onChange={compose.setEmbeds}
          builder={builder}
          setBuilder={setBuilder}
          preview={list => <EmbedsPreview embeds={list} />}
        />
      )}
      <ComposerFrame
        onMouseDown={e => {
          // Keep the caret and phone keyboard in place until the button receives its click.
          if (
            e.button === 0 &&
            ownRef.current === document.activeElement &&
            e.target instanceof Element &&
            e.target.closest('button') &&
            e.currentTarget.contains(e.target)
          )
            e.preventDefault()
        }}
      >
        <FormatToolbar open={formatting.selected} onFormat={formatting.apply} />
        {bar}
        <Inset data-composer-controls="" pad="sm" inset="line" place="relative">
          <Row data-composer-input-row="" gap="none">
            {assist.popups}
            {tools && (
              <Row data-composer-tools="" gap="none" place="shrink-0" look="empty:hidden">
                {tools({
                  embed: cards.can
                    ? { add: () => setBuilder('new'), full: cards.held.length >= EMBEDS_MAX }
                    : undefined,
                  emoji: tab ? anchor => openPicker(tab !== 'emoji', anchor) : undefined,
                  gifs: tab && gifs ? anchor => openPicker(tab !== 'gifs', anchor) : undefined,
                  later:
                    scheduling && !forwardOnly
                      ? () =>
                          openLaterMenu(
                            sendLater.button.current ?? ownRef.current,
                            sendLater.draft,
                            account,
                            sendLater.menuOwner
                          )
                      : undefined,
                })}
              </Row>
            )}
            <textarea
              ref={setInput}
              rows={1}
              {...inputProps}
              {...assist.textarea}
              onFocus={() => {
                setFocused(true)
                sendLater.focused()
              }}
              onBlur={() => {
                assist.textarea.onBlur()
                setFocused(false)
              }}
              onKeyDown={e => {
                if (assist.popupKey(e)) return
                if (formatting.onKeyDown(e)) return
                if (
                  e.key === 'ArrowUp' &&
                  !text &&
                  !e.shiftKey &&
                  !e.altKey &&
                  !e.metaKey &&
                  !e.ctrlKey &&
                  !composing(e) &&
                  compose.editLast()
                ) {
                  e.preventDefault()
                  return
                }
                if (e.key === 'Escape' && !e.nativeEvent.isComposing && replying) {
                  e.preventDefault()
                  compose.cancelReply()
                  return
                }
                if (sendLater.key(e)) return
                if (sendKey(e)) {
                  e.preventDefault()
                  if (forwardOnly) forwardButton.current?.click()
                  else onSend()
                }
              }}
              onPaste={e => {
                if (onPaste?.(e) || convertText(e.clipboardData.getData('text/plain'), true)) {
                  e.preventDefault()
                }
              }}
              placeholder={placeholder}
              className={`${composerTextLook} self-center`}
            />
            {!offerFile && counter}
            {cards.can && (
              <EmbedButton
                disabled={cards.held.length >= EMBEDS_MAX}
                onClick={() => setBuilder('new')}
              />
            )}
            {tab && (
              <IconButton
                ref={pickerButton}
                glyph={
                  tab === 'gifs' ? (
                    <span className="text-xs font-semibold">GIF</span>
                  ) : (
                    <Smile size={18} />
                  )
                }
                label={tab === 'gifs' ? 'GIFs' : 'Emoji'}
                tooltip={gifs ? (tab === 'gifs' ? 'GIFs and emoji' : 'Emoji and GIFs') : 'Emoji'}
                data-expression-picker={tab}
                aria-haspopup="dialog"
                aria-expanded={pickerOpen}
                onPointerEnter={() => {
                  if (tab === 'emoji')
                    void loadEmojiData().catch(background('loading emoji failed'))
                }}
                onClick={() => openPicker(false)}
                {...longPress(() => openPicker(true))}
              />
            )}
            {place && <SendMilestone place={place} draftKey={key} button={sendLater.button} />}
            {sendButton && !forwardOnly && (
              <SendButton
                showLater={scheduling}
                buttonRef={sendLater.button}
                menuOwner={sendLater.menuOwner}
                title={
                  tooLong
                    ? 'Message is too long'
                    : waiting
                      ? `Slow mode: ${clock(slowLeft)}`
                      : 'Send'
                }
                disabled={tooLong || waiting || blocked}
                onSend={onSend}
                draft={sendLater.draft}
              />
            )}
          </Row>
        </Inset>
        {(offerFile || heldText) && (
          <Inset pad="sm" inset="bar" gap="sm" row justify="end">
            {offerFile ? (
              <>
                {counter}
                <Button
                  onClick={() => convertText(compose.getText(), false)}
                  title="Attach the draft as message.txt"
                >
                  Send as a file
                </Button>
              </>
            ) : (
              <>
                <span role="status" className="min-w-0 text-xs text-on-surface-variant">
                  Too long for a message. Attached as message.txt.
                </span>
                <Button onClick={undoTextFile}>Undo</Button>
              </>
            )}
          </Inset>
        )}
      </ComposerFrame>
    </>
  )
}
