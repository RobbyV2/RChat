'use client'
import { notAName, type NameValue } from '../lib/names'
import { Name } from './name'
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react'
import { errorText } from '../lib/store'
import { refusalOf } from '../lib/api_errors'
import { blockedText } from '../lib/guard_text'
import { Button, LinkButton } from './controls'
import { ComposerFrame } from './composer_frame'
import { LinkClipBar } from './forwards'
import { bindDraftLinks, insertPlace } from '../lib/insert_place'
import { useAccount } from '../lib/client/react'
import type { LinkClip } from '../lib/forward'
import { Inset } from './layout'
import { useTextAssist } from './text_assist'
import { composerTextLook } from '../lib/controls'
import { useCountdown } from '../lib/countdown'
import { clock, slowRefusalWait } from '../lib/slowmode'
import { SlowNotice } from './slow_notice'

const sendError = (e: unknown) => {
  const refused = refusalOf(e)
  return refused.kind === 'blocked' ? blockedText(refused.ruleMessage) : errorText(e)
}

function GuestDraftField({
  draftKey,
  text,
  field,
  change,
  label,
  busy,
  onKeyDown,
}: {
  draftKey: string
  text: string
  field: RefObject<HTMLTextAreaElement | null>
  change(value: string): void
  label: string
  busy: boolean
  onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>): void
}) {
  const assist = useTextAssist({
    listKey: draftKey,
    text,
    getText: () => field.current?.value ?? text,
    setText: change,
    inputRef: field,
    paused: busy,
    maxHeight: 160,
    channelsOnly: true,
  })
  return (
    <>
      {assist.popups}
      <textarea
        ref={field}
        data-composer="text"
        aria-label={label}
        rows={1}
        disabled={busy}
        {...assist.textarea}
        placeholder={label}
        className={`${composerTextLook} self-center`}
        onKeyDown={e => {
          if (!assist.popupKey(e)) onKeyDown(e)
        }}
      />
    </>
  )
}

export function TextComposer({
  send,
  label = 'Message',
  inputRef,
  draftKey,
  linkClip,
  initialText = '',
  onTextChange,
  reply,
  cancelReply,
  slowUntil = 0,
  showSlowWait = false,
}: {
  send: (content: string) => Promise<void>
  label?: string
  inputRef?: RefObject<HTMLTextAreaElement | null>
  draftKey?: string | null
  linkClip?: LinkClip
  initialText?: string
  onTextChange?: (value: string) => void
  reply?: NameValue
  cancelReply?: () => void
  slowUntil?: number
  showSlowWait?: boolean
}) {
  const ownRef = useRef<HTMLTextAreaElement>(null)
  const field = inputRef ?? ownRef
  const [text, setText] = useState(initialText)
  const account = useAccount()
  const remaining = useCountdown(slowUntil)
  const change = useCallback(
    (value: string) => {
      setText(value)
      onTextChange?.(value)
    },
    [onTextChange]
  )
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  useEffect(() => {
    if (draftKey && field.current)
      return bindDraftLinks(account, field.current, null, change, () => !pending.current)
  }, [account, change, draftKey, field])
  const submit = async () => {
    if (pending.current || !text.trim() || remaining > 0) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      await send(text)
      change('')
    } catch (e) {
      if (slowRefusalWait(e) === null) setError(sendError(e))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }
  const sendKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      void submit()
    }
  }
  return (
    <Inset
      as="form"
      pad="sm"
      gap="2xs"
      place="shrink-0"
      onSubmit={e => {
        e.preventDefault()
        void submit()
      }}
    >
      {showSlowWait && remaining > 0 && (
        <Inset pad="sm" inset="sides" row text="xs" ink="muted">
          <SlowNotice seconds={0} exempt={false} left={remaining} />
        </Inset>
      )}
      <ComposerFrame>
        {linkClip && (
          <LinkClipBar clip={linkClip} insert={href => insertPlace(field.current, href, change)} />
        )}
        {reply && (
          <Inset row pad="sm" inset="line" gap="xs" justify="between" text="xs">
            <span className="truncate">
              Reply to <Name of={reply} />
            </span>
            <LinkButton onClick={cancelReply}>Cancel reply</LinkButton>
          </Inset>
        )}
        <Inset row pad="sm" inset="line" gap="xs" align="end" place="relative">
          {draftKey ? (
            <GuestDraftField
              draftKey={draftKey}
              text={text}
              field={field}
              change={change}
              label={label}
              busy={busy}
              onKeyDown={sendKey}
            />
          ) : (
            <textarea
              ref={field}
              data-composer="text"
              aria-label={label}
              placeholder={label}
              rows={1}
              value={text}
              disabled={busy}
              onChange={e => change(e.target.value)}
              onKeyDown={sendKey}
              className={`${composerTextLook} self-center`}
            />
          )}
          <Button
            type="submit"
            variant="filled"
            size="md"
            disabled={busy || !text.trim() || remaining > 0}
            title={remaining ? notAName(`Slow mode: ${clock(remaining)}`) : undefined}
          >
            Send
          </Button>
        </Inset>
      </ComposerFrame>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
    </Inset>
  )
}
