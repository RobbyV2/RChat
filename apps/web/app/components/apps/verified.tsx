'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { ShieldCheck } from 'lucide-react'
import type { AppDefinition } from '../../lib/apps/installed'
import { approvedPublisher, reviewTemplate } from '../../lib/apps/portable'
import type { PublisherQuestion, TemplateSelection } from '../../lib/apps/verified'
import { useAccount } from '../../lib/client/react'
import { Button, CheckRow, TextArea } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'

function Fingerprint({ value }: { value: string }) {
  return (
    <Stack as="p" gap="2xs">
      Publisher key fingerprint (SHA-256)
      <code dir="ltr" className="select-all break-all text-sm">
        {value}
      </code>
    </Stack>
  )
}

export function PublisherApproval({ question }: { question: PublisherQuestion }) {
  const [checked, setChecked] = useState(false)
  const title = useRef<HTMLHeadingElement>(null)
  useLayoutEffect(() => {
    title.current?.focus()
  }, [])
  return (
    <Stack as="section" aria-label="Publisher approval" gap="sm" look="wrap-anywhere">
      <h4 ref={title} tabIndex={-1} className="font-medium">
        Check the publisher key
      </h4>
      <p>
        <bdi>
          <Masked text={question.name} />
        </bdi>{' '}
        ({question.app} · {question.version}) by{' '}
        <bdi>
          <Masked text={question.author} />
        </bdi>
      </p>
      <p>
        The signature matches this key. Anyone can claim an author name. Compare the complete
        fingerprint with one you received from the publisher through a separate channel.
      </p>
      <Fingerprint value={question.fingerprint} />
      <p className="text-sm text-on-surface-variant">
        During this session, later imports for this app ID here must use the same key. Each package
        needs your approval.
      </p>
      <CheckRow
        label="I checked the fingerprint and trust this publisher for this import"
        checked={checked}
        onChange={setChecked}
      />
      <Row gap="sm" wrap>
        <Button size="md" onClick={question.cancel}>
          Cancel import
        </Button>
        <Button
          size="md"
          variant="filled"
          disabled={!checked || question.signal.aborted}
          onClick={() => {
            if (checked) question.accept([question.fingerprint, question.manifestHash])
          }}
        >
          Approve publisher for this import
        </Button>
      </Row>
    </Stack>
  )
}

export function TemplateSummary({
  selected,
  load,
}: {
  selected: TemplateSelection
  load: () => void
}) {
  const fingerprint = approvedPublisher(selected)
  if (selected.fingerprint && !fingerprint)
    return <p role="alert">Reopen the template to review this publisher again.</p>
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <p role="status">
        <bdi>
          <Masked text={selected.name} />
        </bdi>{' '}
        ({selected.id} · {selected.version}) by{' '}
        <bdi>
          <Masked text={selected.author} />
        </bdi>
        {!fingerprint && ' (unverified)'}
      </p>
      {fingerprint && (
        <>
          <Row gap="xs" wrap>
            <ShieldCheck size={16} aria-hidden />
            <strong>Verified publisher key for this package</strong>
          </Row>
          <Fingerprint value={fingerprint} />
          <p>
            The editable copy is unsigned. Its preview, installation and exports will show the
            author as unverified.
          </p>
        </>
      )}
      <p>
        {selected.collections} collections · {selected.pages} pages
      </p>
      <Button variant="filled" onClick={load}>
        {fingerprint ? 'Load unsigned copy into editor' : 'Load into editor'}
      </Button>
    </Stack>
  )
}

export function TemplateImport({
  initial,
  place,
  choose,
}: {
  initial?: AppDefinition
  place: string | number
  choose: (definition: AppDefinition) => void
}) {
  const session = useAccount().lifetime.sessionMark()
  const current = useConfirmation()
  const active = useRef<AbortController | null>(null)
  const [source, setSource] = useState('')
  const [question, setQuestion] = useState<PublisherQuestion>()
  const [selected, setSelected] = useState<TemplateSelection>()
  const { busy, run, error, fail } = useAction()

  useLayoutEffect(() => {
    const close = () => {
      active.current?.abort()
      setSource('')
      setQuestion(undefined)
      setSelected(undefined)
    }
    session.addEventListener('abort', close)
    return () => {
      session.removeEventListener('abort', close)
      active.current?.abort()
    }
  }, [session, place])

  const reset = () => {
    active.current?.abort()
    setQuestion(undefined)
    setSelected(undefined)
    fail(null)
  }
  const load = (input: Blob | string) => {
    if (busy || !current()) return
    reset()
    if (typeof input !== 'string') setSource('')
    const stop = new AbortController()
    active.current = stop
    const valid = () => current() && !stop.signal.aborted && !session.aborted
    void run(
      async () => {
        try {
          const result = await reviewTemplate(
            input,
            {
              signal: stop.signal,
              session,
              place,
              current: valid,
              present: setQuestion,
            },
            initial
          )
          if (valid() && result) setSelected(result)
        } finally {
          if (active.current === stop) setQuestion(undefined)
        }
      },
      { ignore: () => !valid() }
    )
  }
  return (
    <Surface
      pad="md"
      gap="sm"
      tone="low"
      border
      radius="lg"
      place="min-w-0"
      onDragOver={e => e.preventDefault()}
      onDrop={e => {
        e.preventDefault()
        e.stopPropagation()
        const files = e.dataTransfer.files
        if (busy) {
          if (files.length) {
            reset()
            fail('The previous review was canceled. Choose the new template again.')
          }
          return
        }
        if (files.length === 1) load(files[0])
        else if (files.length > 1) {
          reset()
          fail('Choose one complete template at a time.')
        }
      }}
    >
      <Stack as="fieldset" disabled={busy} gap="sm" place="min-w-0">
        <Stack as="label" gap="xs">
          Choose or drop a .rchat-app file
          <input
            type="file"
            className="max-w-full"
            accept=".rchat-app"
            onChange={e => {
              const file = e.target.files?.[0]
              e.target.value = ''
              if (file) load(file)
            }}
          />
        </Stack>
        <TextArea
          label="App share string"
          rows={2}
          value={source}
          placeholder="rchat-app:1:"
          autoComplete="off"
          spellCheck={false}
          onChange={e => {
            reset()
            setSource(e.target.value)
          }}
        />
        <Button
          variant="tonal"
          disabled={busy || !source.trim()}
          onClick={() => load(source.trim())}
        >
          Check share string
        </Button>
      </Stack>
      {busy && !question && <p role="status">Checking template…</p>}
      {question && <PublisherApproval key={question.id} question={question} />}
      {error && (
        <p role="alert" className="text-error">
          <Masked text={error} />
        </p>
      )}
      {selected && (
        <TemplateSummary
          selected={selected}
          load={() => {
            try {
              choose(selected.draft())
            } catch (e) {
              reset()
              fail(e instanceof Error ? e.message : 'Reopen the template to review it again.')
            }
          }}
        />
      )}
    </Surface>
  )
}
