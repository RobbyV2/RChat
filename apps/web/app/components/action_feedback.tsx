'use client'

import { useEffect, useState } from 'react'
import { client } from '../lib/client/client'
import type { Feedback } from '../lib/actions/types'
import { personCalled } from '../lib/names'
import { closePalette } from '../lib/palette_store'
import { time } from '../lib/platform/time'
import { Button } from './controls'
import { Name } from './name'
import { Row } from './layout'
import { layerAbove } from '../lib/layer_focus'

export function ActionFeedback({
  feedback,
  dismiss,
  inline = false,
}: {
  feedback: Feedback
  dismiss: () => void
  inline?: boolean
}) {
  const [expired, setExpired] = useState<Feedback | null>(null)
  const undo = expired !== feedback && feedback.undo
  const restore = () => {
    if (!undo) return
    dismiss()
    void Promise.resolve()
      .then(undo)
      .then(
        () => client.toasts.ok('Undone'),
        error => client.toasts.fail(error instanceof Error ? error.message : 'Could not undo')
      )
  }
  const open = () => {
    dismiss()
    if (inline) closePalette()
    feedback.open?.run()
  }
  useEffect(() => {
    if (!feedback.undo) return
    return time().after(10_000, () => setExpired(feedback))
  }, [feedback])
  useEffect(() => {
    if (!inline) return
    const key = (e: KeyboardEvent) => {
      const palette = document.querySelector<HTMLElement>('[data-palette]')
      if (!palette || layerAbove(palette) || e.isComposing || e.defaultPrevented) return
      if (
        e.key === 'Enter' &&
        feedback.open &&
        !e.altKey &&
        !e.shiftKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        e.target instanceof HTMLInputElement
      ) {
        e.preventDefault()
        open()
      } else if (undo && (e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'z') {
        e.preventDefault()
        restore()
      } else if (
        !feedback.cancel &&
        !e.altKey &&
        !e.shiftKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        !['Tab', 'Enter', 'Escape'].includes(e.key)
      ) {
        dismiss()
      }
    }
    window.addEventListener('keydown', key, true)
    return () => window.removeEventListener('keydown', key, true)
  })
  return (
    <Row gap="sm" wrap>
      <span
        role="status"
        className={`min-w-0 flex-1 whitespace-pre-wrap wrap-anywhere text-sm ${feedback.kind === 'error' ? 'text-error' : ''}`}
      >
        {feedback.text}
        {feedback.name && (
          <>
            {' '}
            <Name of={personCalled(feedback.name, null, false)} />
          </>
        )}
        {feedback.onlyYou && <span className="text-xs text-on-surface-variant"> · Only you</span>}
      </span>
      {feedback.open && <Button onClick={open}>{feedback.open.label}</Button>}
      {undo && <Button onClick={restore}>Undo</Button>}
      {feedback.cancel && <Button onClick={feedback.cancel}>Cancel</Button>}
    </Row>
  )
}
