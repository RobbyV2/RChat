'use client'

import { useRef, useState } from 'react'
import { MAX_SHAPES, type Shape } from '../../lib/apps/office'
import { useMask } from '../../lib/store'
import { Button, Pressable, Select, Slider, TextArea } from '../controls'
import { Row, Stack } from '../layout'
import { Masked, Note } from '../ui'
import { appSummary } from './view_layout'

const styles = {
  note: 'rounded-md bg-secondary-container text-on-secondary-container',
  box: 'rounded-lg border-2 border-primary bg-surface-container',
  oval: 'rounded-full border-2 border-primary bg-surface-container',
}
const clamp = (v: number) => Math.max(0, Math.min(100, Math.round(v)))

export function OfficeScene({
  shapes,
  onChange,
}: {
  shapes: Shape[]
  onChange?: (next: { shapes: Shape[] }) => void
}) {
  const [selected, setSelected] = useState(0)
  const mask = useMask()
  const index = Math.min(selected, shapes.length - 1)
  const shape = shapes[index]
  const board = useRef<HTMLDivElement>(null)
  const drag = useRef<{ x: number; y: number; id: number } | null>(null)
  const [moving, setMoving] = useState<Shape | null>(null)
  const edit = (patch: Partial<Shape>) =>
    onChange?.({ shapes: shapes.map((s, i) => (i === index ? { ...s, ...patch } : s)) })

  return (
    <Stack gap="sm">
      {onChange && (
        <Row gap="xs" wrap>
          {(['note', 'box', 'oval'] as const).map(kind => (
            <Button
              key={kind}
              disabled={shapes.length >= MAX_SHAPES}
              onClick={() => {
                const place = ((shapes.length * 13) % 84) + 8
                onChange({ shapes: [...shapes, { kind, text: '', x: place, y: place }] })
                setSelected(shapes.length)
              }}
            >
              Add {kind}
            </Button>
          ))}
        </Row>
      )}
      <div
        ref={board}
        className="relative aspect-video overflow-hidden rounded-xl border border-outline-variant bg-surface"
      >
        {!shapes.length && <Note>Empty whiteboard</Note>}
        {shapes.map((s, i) => {
          const active = i === index && !!onChange
          const { x, y } = active && moving ? moving : s
          const content = (
            <span
              className={`flex size-full items-center justify-center overflow-hidden text-sm ${styles[s.kind]} ${active ? 'ring-2 ring-inset ring-primary' : ''}`}
            >
              <span className="max-w-full truncate">{mask(s.text) || s.kind}</span>
            </span>
          )
          return (
            <div
              key={i}
              className="absolute size-1/4 touch-none select-none"
              style={{ left: x * 0.75 + '%', top: y * 0.75 + '%' }}
            >
              {onChange ? (
                <Pressable
                  place="w-full h-full"
                  aria-pressed={active}
                  onClick={() => setSelected(i)}
                  onPointerDown={e => {
                    if (!e.isPrimary || e.button !== 0) return
                    setSelected(i)
                    e.currentTarget.setPointerCapture(e.pointerId)
                    drag.current = { x: e.clientX, y: e.clientY, id: e.pointerId }
                  }}
                  onPointerMove={e => {
                    const start = drag.current
                    if (start?.id !== e.pointerId || !board.current) return
                    const { width, height } = board.current.getBoundingClientRect()
                    if (!width || !height) return
                    setMoving({
                      ...s,
                      x: clamp(s.x + (e.clientX - start.x) / (width * 0.0075)),
                      y: clamp(s.y + (e.clientY - start.y) / (height * 0.0075)),
                    })
                  }}
                  onPointerUp={e => {
                    if (drag.current?.id === e.pointerId && moving) edit(moving)
                  }}
                  onLostPointerCapture={() => {
                    drag.current = null
                    setMoving(null)
                  }}
                >
                  {content}
                </Pressable>
              ) : (
                content
              )}
            </div>
          )
        })}
      </div>
      {onChange && shape && (
        <>
          <Select
            label="Selected shape"
            value={index}
            onChange={e => setSelected(Number(e.currentTarget.value))}
          >
            {shapes.map((s, i) => (
              <option key={i} value={i}>
                {i + 1}. {s.kind} {mask(s.text)}
              </option>
            ))}
          </Select>
          <TextArea
            label="Shape text"
            rows={2}
            maxLength={500}
            value={shape.text}
            onChange={e => edit({ text: e.currentTarget.value })}
          />
          <Slider
            label="Horizontal position"
            value={shape.x}
            min={0}
            max={100}
            step={1}
            onChange={x => edit({ x })}
          />
          <Slider
            label="Vertical position"
            value={shape.y}
            min={0}
            max={100}
            step={1}
            onChange={y => edit({ y })}
          />
          <Row gap="xs" wrap>
            <Button
              disabled={index === shapes.length - 1}
              onClick={() => {
                onChange({ shapes: [...shapes.filter((_, i) => i !== index), shape] })
                setSelected(shapes.length - 1)
              }}
            >
              Bring to front
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                onChange({ shapes: shapes.filter((_, i) => i !== index) })
                setSelected(Math.max(0, index - 1))
              }}
            >
              Remove shape
            </Button>
          </Row>
        </>
      )}
      {!!shapes.length && (
        <details>
          <summary className={appSummary}>Shapes and text</summary>
          <ol className="md-list list-decimal whitespace-pre-wrap wrap-anywhere">
            {shapes.map((s, i) => (
              <li key={i}>
                {s.kind} ({s.x}%, {s.y}%) <Masked text={s.text} />
              </li>
            ))}
          </ol>
        </details>
      )}
    </Stack>
  )
}
