'use client'
import type { NameValue } from '../lib/names'
import { Name } from './name'
import { useRef, useState, type RefObject } from 'react'
import { errorText } from '../lib/store'
import { Button, LinkButton } from './controls'
import { ComposerFrame } from './composer_frame'
import { LinkClipBar } from './forwards'
import { insertPlace } from '../lib/insert_place'
import type { LinkClip } from '../lib/forward'
import { Inset } from './layout'
import { composerTextLook } from '../lib/controls'

export function TextComposer({
  send,
  label = 'Message',
  inputRef,
  linkClip,
  initialText = '',
  onTextChange,
  reply,
  cancelReply,
}: {
  send: (content: string) => Promise<void>
  label?: string
  inputRef?: RefObject<HTMLTextAreaElement | null>
  linkClip?: LinkClip
  initialText?: string
  onTextChange?: (value: string) => void
  reply?: NameValue
  cancelReply?: () => void
}) {
  const ownRef = useRef<HTMLTextAreaElement>(null)
  const field = inputRef ?? ownRef
  const [text, setText] = useState(initialText)
  const change = (value: string) => {
    setText(value)
    onTextChange?.(value)
  }
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const submit = async () => {
    if (pending.current || !text.trim()) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      await send(text)
      change('')
    } catch (e) {
      setError(errorText(e))
    } finally {
      pending.current = false
      setBusy(false)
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
      <ComposerFrame>
        {linkClip && (
          <LinkClipBar clip={linkClip} insert={href => insertPlace(field.current, href, change)} />
        )}
        {reply && (
          <Inset row pad="md" inset="bar" gap="sm" justify="between" text="xs">
            <span className="truncate">
              Reply to <Name of={reply} />
            </span>
            <LinkButton onClick={cancelReply}>Cancel reply</LinkButton>
          </Inset>
        )}
        <Inset row pad="md" inset="bar" gap="sm" align="end">
          <textarea
            ref={field}
            data-composer="text"
            aria-label={label}
            placeholder={label}
            rows={1}
            value={text}
            disabled={busy}
            onChange={e => change(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault()
                void submit()
              }
            }}
            className={composerTextLook}
          />
          <Button type="submit" variant="filled" size="md" disabled={busy || !text.trim()}>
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
