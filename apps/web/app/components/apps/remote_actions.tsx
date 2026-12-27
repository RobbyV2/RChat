'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { useStore as useSnapshot } from 'zustand'
import type { AppRecord } from '../../lib/apps/installed'
import type { RemoteSession } from '../../lib/apps/remote'
import { remoteFields, type Input, type Receipt } from '../../lib/apps/remote_protocol'
import { handleName, instanceAddress } from '../../lib/names'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { FieldError, Masked, Note } from '../ui'
import { RemoteFields } from './remote_fields'

export function RemoteData({ value }: { value: unknown }) {
  return (
    <pre className="max-h-64 overflow-auto whitespace-pre-wrap text-sm wrap-anywhere">
      <Masked text={JSON.stringify(value, null, 2) ?? ''} />
    </pre>
  )
}

export function useRemoteAction() {
  const action = useAction()
  const pending = useRef<AbortController | null>(null)
  useLayoutEffect(() => () => pending.current?.abort(), [])
  const send = <T,>(work: (signal: AbortSignal) => Promise<T>, done: (answer: T) => void) =>
    void action.run(async () => {
      const request = new AbortController()
      pending.current = request
      const result = await work(request.signal)
      if (!request.signal.aborted) done(result)
    })
  return { ...action, send }
}

export function RemoteAction({
  remote,
  row,
  reload,
}: {
  remote: RemoteSession
  row?: AppRecord
  reload?: () => void
}) {
  const [expanded, show] = useState(false)
  const [name, setName] = useState('')
  const [source, setSource] = useState('{}')
  const [review, preview] = useState<{ args: Input; reply: Receipt }>()
  const [receipt, finish] = useState<Receipt>()
  const { busy, send, error, fail } = useRemoteAction()
  const run = () =>
    send(async stop => {
      const args = remoteFields(source)
      const reply = await remote.run(name, args, false, row, stop)
      return { args, reply }
    }, preview)
  const edit = () => {
    fail(null)
    finish(undefined)
  }
  return (
    <Stack gap="sm">
      <Button
        aria-expanded={expanded}
        place="self-start"
        disabled={busy}
        onClick={() => {
          show(!expanded)
          preview(undefined)
          edit()
        }}
      >
        {expanded ? 'Hide action' : row ? 'Run a record action' : 'Run an app action'}
      </Button>
      {expanded && (
        <Surface pad="sm" gap="sm" border>
          {review ? (
            <>
              <p>Proposed record changes · {review.reply.writes}</p>
              <RemoteData value={review.reply.result} />
              <Note>
                Run <Masked text={name} /> on <Name of={instanceAddress(remote.origin.slice(8))} />{' '}
                with your access?
              </Note>
              <Row gap="sm" wrap>
                <Button
                  disabled={busy}
                  onClick={() => {
                    preview(undefined)
                    edit()
                  }}
                >
                  Back
                </Button>
                <Button
                  busy={busy}
                  variant="filled"
                  onClick={() =>
                    send(
                      stop => remote.run(name, review.args, true, row, stop),
                      reply => {
                        finish(reply)
                        preview(undefined)
                        reload?.()
                      }
                    )
                  }
                >
                  Run as me
                </Button>
              </Row>
            </>
          ) : (
            <>
              <TextField
                disabled={busy}
                label="Action name"
                autoComplete="off"
                value={name}
                onChange={e => {
                  setName(e.currentTarget.value)
                  edit()
                }}
              />
              <RemoteFields
                disabled={busy}
                label="Arguments"
                source={source}
                change={next => {
                  setSource(next)
                  edit()
                }}
              />
              <Button place="self-start" busy={busy} disabled={!name} onClick={run}>
                Preview remote action
              </Button>
            </>
          )}
          {receipt && (
            <>
              <p role="status">Action complete.</p>
              <RemoteData value={receipt.result} />
            </>
          )}
          <FieldError message={error} />
        </Surface>
      )}
    </Stack>
  )
}

export function RemoteSignals({ remote }: { remote: RemoteSession }) {
  const { events, listening } = useSnapshot(remote.store)
  const [name, setName] = useState('')
  const [source, setSource] = useState('{}')
  const [sent, done] = useState(false)
  const { send, busy, error, fail } = useRemoteAction()
  const reset = () => {
    done(false)
    fail(null)
  }
  return (
    <Stack gap="sm">
      <Button
        place="self-start"
        aria-expanded={listening}
        disabled={busy}
        onClick={() => {
          remote.listen(!listening)
          reset()
        }}
      >
        {listening ? 'Stop live signals' : 'Open live signals'}
      </Button>
      {listening && (
        <Surface pad="sm" gap="xs" border>
          {!events.length && <Note>No recent signals</Note>}
          {events.map(event => (
            <Stack gap="xs" key={event.id}>
              <p>
                <Name of={handleName(event.from)} /> · <Masked text={event.name} />
              </p>
              <RemoteData value={event.values} />
            </Stack>
          ))}
          <Note>The other instance receives your account address and the values you send.</Note>
          <TextField
            label="Signal name"
            disabled={busy}
            autoComplete="off"
            value={name}
            onChange={e => {
              setName(e.currentTarget.value)
              reset()
            }}
          />
          <RemoteFields
            label="Signal values"
            disabled={busy}
            source={source}
            change={next => {
              setSource(next)
              reset()
            }}
          />
          <Button
            place="self-start"
            busy={busy}
            disabled={!name}
            onClick={() =>
              send(
                stop => remote.send(name, remoteFields(source), stop),
                () => {
                  done(true)
                  void remote.refresh()
                }
              )
            }
          >
            Send signal
          </Button>
          {sent && <p role="status">Signal sent.</p>}
          <FieldError message={error} />
        </Surface>
      )}
    </Stack>
  )
}
