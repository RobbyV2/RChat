'use client'

import { Bold, Heading2, Italic, List } from 'lucide-react'
import { useRef, useState } from 'react'
import Markdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { remarkMask } from '../../lib/profanity'
import { useMask } from '../../lib/store'
import { Button, Chip, IconButton, TextArea } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked, MaskedWord, MaskedWords, Note } from '../ui'
import { OfficeFiles } from './office_files'

// Documents are self-contained. Render the words of links and images without
// navigating, loading resources, or handing raw HTML to the browser.
const markdownComponents: Components = {
  span: ({ children, ...props }) =>
    'data-masked' in props ? (
      <MaskedWord
        hidden={String(props['data-masked'])}
        word={String((props as Record<string, unknown>)['data-mask-word'])}
      >
        {children}
      </MaskedWord>
    ) : (
      <span>{children}</span>
    ),
  a: ({ children }) => <span>{children}</span>,
  img: ({ alt }) => <span>{alt}</span>,
  p: ({ children }) => <p className="md-p">{children}</p>,
  h1: ({ children }) => <h1 className="md-heading text-xl">{children}</h1>,
  h2: ({ children }) => <h2 className="md-heading text-lg">{children}</h2>,
  h3: ({ children }) => <h3 className="md-heading text-base">{children}</h3>,
  h4: ({ children }) => <h4 className="md-heading text-sm">{children}</h4>,
  ol: ({ children }) => <ol className="md-list list-decimal">{children}</ol>,
  ul: ({ children }) => <ul className="md-list list-disc">{children}</ul>,
  blockquote: ({ children }) => <blockquote className="md-quote">{children}</blockquote>,
  code: ({ children }) => <code className="md-code">{children}</code>,
  pre: ({ children }) => <pre className="md-pre">{children}</pre>,
  th: ({ children }) => <th className="md-cell text-left">{children}</th>,
  td: ({ children }) => <td className="md-cell">{children}</td>,
}
const marks = [
  [Bold, 'Bold', '**', '**'],
  [Italic, 'Italic', '_', '_'],
  [Heading2, 'Heading', '## ', ''],
  [List, 'List item', '- ', ''],
] as const

export function OfficeText({
  text,
  markdown,
  onChange,
}: {
  text: string
  markdown: boolean
  onChange?: (text: string) => void
}) {
  const editor = useRef<HTMLTextAreaElement>(null)
  const mask = useMask()
  const [preview, setPreview] = useState(markdown)
  const [source, setSource] = useState(false)
  // Markdown can expand a short input into many nested blocks or table cells.
  // Keep the original text available for oversized or complex documents.
  const canPreview =
    text.length <= 64 * 1024 &&
    !/^(?:[ \t]*>){64}/m.test(text) &&
    (text.match(/[>*_[\]|~]/g)?.length ?? 0) <= 1024
  const format = (start: string, end: string) => {
    const area = editor.current
    if (!area || !onChange) return
    const from = area.selectionStart
    const to = area.selectionEnd
    const prefix = !end && from > 0 && text[from - 1] !== '\n' ? '\n' + start : start
    const next = text.slice(0, from) + prefix + text.slice(from, to) + end + text.slice(to)
    onChange(next)
    area.focus()
    // Selection is clamped to the old length until React has committed the new text.
    queueMicrotask(() => area.setSelectionRange(from + prefix.length, to + prefix.length))
  }

  return (
    <Stack gap="sm" place="min-w-0">
      {onChange && (
        <>
          <Row gap="xs" wrap>
            {markdown &&
              marks.map(([icon, label, start, end]) => (
                <IconButton
                  key={label}
                  icon={icon}
                  label={label}
                  onClick={() => format(start, end)}
                />
              ))}
            {canPreview && (
              <Chip on={preview} onClick={() => setPreview(!preview)}>
                Markdown preview
              </Chip>
            )}
          </Row>
          <TextArea
            ref={editor}
            label={markdown ? 'Markdown' : 'Text'}
            labelShown={false}
            rows={9}
            resize="y"
            mono={markdown}
            value={text}
            onChange={event => onChange(event.currentTarget.value)}
          />
        </>
      )}
      {!onChange && markdown && canPreview && (
        <Button place="self-start" onClick={() => setSource(!source)}>
          {source ? 'Show preview' : 'Show source'}
        </Button>
      )}
      {!canPreview && markdown && <Note>Preview unavailable for long or deeply nested text.</Note>}
      {canPreview && preview && !source && text ? (
        <Surface pad="md" border look="max-h-96 overflow-auto text-sm wrap-anywhere">
          <MaskedWords>
            <Markdown
              skipHtml
              remarkPlugins={[remarkGfm, remarkMask(mask)]}
              components={markdownComponents}
            >
              {text}
            </Markdown>
          </MaskedWords>
        </Surface>
      ) : !onChange ? (
        <div className="max-h-96 overflow-auto text-sm whitespace-pre-wrap wrap-anywhere">
          {text ? <Masked text={text} /> : 'Empty document'}
        </div>
      ) : null}
      <OfficeFiles format={markdown ? 'Markdown' : 'text'} read={() => text} apply={onChange} />
    </Stack>
  )
}
