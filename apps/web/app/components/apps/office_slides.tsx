'use client'

import { ChevronLeft, ChevronRight, Play } from 'lucide-react'
import { useState } from 'react'
import { MAX_SLIDES, type Slide } from '../../lib/apps/office'
import { useMask } from '../../lib/store'
import { Button, IconButton, Select, TextArea, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Dialog, Masked } from '../ui'
import { appSummary } from './view_layout'

const focusPresentation = (node: HTMLElement | null) => node?.focus()

export function OfficeSlides({
  slides,
  onChange,
  presentable = true,
}: {
  slides: Slide[]
  onChange?: (next: { slides: Slide[] }) => void
  presentable?: boolean
}) {
  const [active, setActive] = useState(0)
  const [presenting, setPresenting] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const mask = useMask()
  const index = Math.min(slides.length - 1, active)
  const slide = slides[index]
  const choose = (i: number) => {
    setDeleting(false)
    setActive(Math.max(0, Math.min(slides.length - 1, i)))
  }
  const edit = (patch: Partial<Slide>) =>
    onChange?.({ slides: slides.map((s, i) => (i === index ? { ...s, ...patch } : s)) })
  const move = (to: number) => {
    const next = slides.slice()
    next.splice(index, 1)
    next.splice(to, 0, slide)
    onChange?.({ slides: next })
    choose(to)
  }
  const view = (
    <Surface pad="lg" gap="md" border look="aspect-video w-full overflow-auto wrap-anywhere">
      <Stack gap="md" place="my-auto">
        <h2 className={presenting ? 'text-4xl font-semibold' : 'text-xl font-semibold'}>
          <Masked text={slide.title || 'Untitled slide'} />
        </h2>
        <p className={presenting ? 'text-2xl whitespace-pre-wrap' : 'whitespace-pre-wrap'}>
          <Masked text={slide.body} />
        </p>
      </Stack>
    </Surface>
  )
  const controls = (
    <Row gap="sm" justify="center">
      <IconButton
        icon={ChevronLeft}
        label="Previous slide"
        disabled={index === 0}
        onClick={() => choose(index - 1)}
      />
      <span className="text-sm tabular-nums" aria-live="polite">
        Slide {index + 1} of {slides.length}
      </span>
      <IconButton
        icon={ChevronRight}
        label="Next slide"
        disabled={index === slides.length - 1}
        onClick={() => choose(index + 1)}
      />
    </Row>
  )
  return (
    <Stack gap="sm">
      <Row gap="xs" wrap>
        <Select
          label="Slides"
          labelShown={false}
          grow
          value={index}
          onChange={event => choose(Number(event.currentTarget.value))}
        >
          {slides.map((item, i) => (
            <option key={i} value={i}>
              {i + 1}. {mask(item.title) || 'Untitled slide'}
            </option>
          ))}
        </Select>
        {presentable && (
          <Button icon={Play} onClick={() => setPresenting(true)}>
            Present
          </Button>
        )}
      </Row>
      {!presenting && view}
      {controls}
      {onChange && (
        <>
          <TextField
            label="Slide title"
            value={slide.title}
            onChange={e => edit({ title: e.currentTarget.value })}
          />
          <TextArea
            label="Slide body"
            rows={4}
            value={slide.body}
            onChange={e => edit({ body: e.currentTarget.value })}
          />
          <Row gap="xs" wrap>
            <Button
              variant="tonal"
              disabled={slides.length >= MAX_SLIDES}
              onClick={() => {
                const next = slides.slice()
                next.splice(index + 1, 0, { title: '', body: '' })
                onChange({ slides: next })
                setDeleting(false)
                setActive(index + 1)
              }}
            >
              Add slide
            </Button>
            <Button disabled={!index} onClick={() => move(index - 1)}>
              Move earlier
            </Button>
            <Button disabled={index === slides.length - 1} onClick={() => move(index + 1)}>
              Move later
            </Button>
            {slides.length > 1 && (
              <Button
                variant="danger"
                onClick={() => {
                  if (!deleting) return setDeleting(true)
                  onChange({ slides: slides.filter((_, i) => i !== index) })
                  choose(index - 1)
                }}
              >
                {deleting ? 'Confirm deletion' : 'Delete slide'}
              </Button>
            )}
            {deleting && <Button onClick={() => setDeleting(false)}>Cancel</Button>}
          </Row>
        </>
      )}
      <details>
        <summary className={appSummary}>Slide outline</summary>
        {slides.map((s, i) => (
          <Surface key={i} pad="sm" look="whitespace-pre-wrap wrap-anywhere">
            <strong>
              {i + 1}. <Masked text={s.title} />
            </strong>
            <Masked text={s.body} />
          </Surface>
        ))}
      </details>
      {presenting && (
        <Dialog title="Presentation" size="full" top onClose={() => setPresenting(false)}>
          <Stack
            gap="md"
            tabIndex={0}
            ref={focusPresentation}
            onKeyDown={e => {
              if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return
              e.preventDefault()
              e.stopPropagation()
              choose(index + (e.key === 'ArrowRight' ? 1 : -1))
            }}
          >
            {view}
            {controls}
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}
