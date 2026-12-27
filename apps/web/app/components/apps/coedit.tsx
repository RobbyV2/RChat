'use client'

import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useStore as useSnapshot } from 'zustand'
import { coeditSession, type CoeditView } from '../../lib/apps/coedit'
import { coeditSource, coeditViewer } from '../../lib/apps/coedit_api'
import { textChange } from '../../lib/apps/coedit_merge'
import type { AppRecord, Field, InstalledApp } from '../../lib/apps/installed'
import { documentValue } from '../../lib/apps/structured'
import { client } from '../../lib/client/client'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { Button, TextArea } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError, Masked, Note, TopDialog } from '../ui'
import { StructuredChanges, StructuredDocument } from './structured'

interface Props {
  appId: number
  app?: InstalledApp
  record: AppRecord
  field: Field
  onSaved: () => void
}

export function Coedit(props: Props) {
  const account = useAccount()
  const { app, appId, record, field } = props
  const user = useStore(s => coeditViewer(s, app, account.time.now()))
  const kind = field.doc?.kind
  const value = record.values[field.name]
  const supported = useMemo(() => !!kind && documentValue(kind, value) !== null, [kind, value])
  // A mask can change even when the record version does not. Never hydrate
  // an editor from an absent field or carry it over to a reused record ID.
  if (
    field.type !== 'doc' ||
    !user ||
    !supported ||
    (app && app.id !== appId) ||
    !Object.hasOwn(record.values, field.name) ||
    account.mode !== 'shown'
  )
    return null
  const key = JSON.stringify([
    account.renderKey,
    user,
    appId,
    app?.server,
    app?.dm,
    app?.revision,
    record.collection,
    record.id,
    record.created_at,
    field.name,
    kind,
  ])
  return <Launcher key={key} {...props} />
}

function Launcher(props: Props) {
  const account = useAccount()
  const [opened, open] = useState<AbortSignal | null>(null)
  const close = useCallback(() => open(null), [])
  return (
    <>
      <Button
        place="self-start"
        variant="tonal"
        onClick={() => open(account.lifetime.sessionMark())}
      >
        Edit live
      </Button>
      {opened && !opened.aborted && opened === account.lifetime.sessionMark() && (
        <Editor {...props} session={opened} close={close} />
      )}
    </>
  )
}

type EditorProps = Props & { session: AbortSignal; close: () => void }

function Editor({ appId, app, record, field, onSaved, session, close }: EditorProps) {
  const account = useAccount()
  const saved = useRef(onSaved)
  useLayoutEffect(() => {
    saved.current = onSaved
  }, [onSaved])
  // Pager refreshes replace the record and callback. Only the identity of the
  // document and account owns the editing session, never a changing revision.
  const editor = useMemo(
    () =>
      coeditSession({
        time: account.time,
        session,
        kind: field.doc?.kind,
        maxKiB: field.doc?.max_kib,
        onSaved: () => saved.current(),
        source: coeditSource(account, { app: appId, rec: record.id, field: field.name }, app),
      }),
    [
      account,
      session,
      appId,
      app?.revision,
      app?.server,
      app?.dm,
      record.id,
      field.name,
      field.doc?.kind,
      field.doc?.max_kib,
    ]
  )
  const view = useSnapshot(editor.store)
  const [closing, setClosing] = useState(false)
  const [copyError, setCopyError] = useState<string | null>(null)
  const markdown = field.doc?.kind === 'rich'
  const input = useRef<HTMLTextAreaElement>(null)

  // Native typing already updated the textarea. Apply just the changed span
  // for a remote edit, preserving the caret and selections outside it.
  useLayoutEffect(() => {
    const area = input.current
    if (!area || typeof view.draft !== 'string') return
    const next = view.draft.replace(/\r\n?/g, '\n')
    if (area.value === next) return
    const { text, start, end } = textChange(area.value, next)
    area.setRangeText(text, start, end, 'preserve')
  }, [view.draft])

  useLayoutEffect(() => {
    const stop = editor.connect(!document.hidden)
    const visibility = () => (document.hidden ? editor.pause() : editor.resume())
    const refresh = () => {
      if (!document.hidden) void editor.refresh()
    }
    const beforeLeave = (event: BeforeUnloadEvent) => {
      if (!editor.store.getState().dirty) return
      event.preventDefault()
      event.returnValue = true
    }
    const unsubscribe = client.subscribe(() => {
      if (client.shown() !== account || account.mode !== 'shown') {
        stop()
        close()
      }
    })
    session.addEventListener('abort', close)
    document.addEventListener('visibilitychange', visibility)
    window.addEventListener('beforeunload', beforeLeave)
    window.addEventListener('focus', refresh)
    window.addEventListener('online', refresh)
    return () => {
      unsubscribe()
      stop()
      session.removeEventListener('abort', close)
      document.removeEventListener('visibilitychange', visibility)
      window.removeEventListener('beforeunload', beforeLeave)
      window.removeEventListener('focus', refresh)
      window.removeEventListener('online', refresh)
    }
  }, [account, close, editor, session])

  useLayoutEffect(() => {
    void editor.observe(record.version)
  }, [record.version, editor])

  useLayoutEffect(() => {
    if (closing && !view.dirty) {
      setClosing(false)
      editor.hold(false)
    }
  }, [closing, view.dirty, editor])

  const cancel = () => {
    const current = editor.store.getState()
    if (!current.dirty) return close()
    if (current.busy === 'saving') return
    editor.hold(true)
    setClosing(true)
  }
  const copy = () => {
    const { draft } = editor.store.getState()
    if (draft === null || session.aborted || account.mode !== 'shown') return
    const structured = typeof draft !== 'string'
    try {
      if (
        sharing(account).saveFile(
          structured ? 'draft.json' : markdown ? 'draft.md' : 'draft.txt',
          structured ? JSON.stringify(draft) : draft,
          structured ? 'application/json' : 'text/plain;charset=utf-8'
        )
      ) {
        setCopyError(null)
        return
      }
    } catch {
      /* The system file picker refused the save. */
    }
    setCopyError('Could not save the copy on this device.')
  }

  return (
    <TopDialog
      label="Edit live"
      wide
      onCancel={cancel}
      onKeyDown={event => {
        if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
          event.preventDefault()
          if (!event.nativeEvent.isComposing) void editor.save()
        }
      }}
      actions={
        <Row gap="sm" wrap justify="end">
          {closing && view.dirty ? (
            <>
              <Button
                onClick={() => {
                  setClosing(false)
                  editor.hold(false)
                }}
              >
                Keep editing
              </Button>
              <Button variant="danger" onClick={close}>
                Discard unsaved changes
              </Button>
            </>
          ) : (
            <>
              <Button disabled={view.busy === 'saving'} onClick={cancel}>
                Close
              </Button>
              {view.draft !== null && !view.conflict && (
                <Button
                  variant="filled"
                  disabled={!view.dirty || view.busy === 'saving'}
                  onClick={() => void editor.save()}
                >
                  Save now
                </Button>
              )}
            </>
          )}
        </Row>
      }
    >
      <Stack gap="sm">
        <h2 className="text-lg font-medium wrap-anywhere">
          <Masked text={field.label || field.name} />
        </h2>
        {view.revoked ? (
          <p role="alert">This document is no longer available.</p>
        ) : (
          <>
            {view.draft !== null && (
              <>
                {!view.conflict && (
                  <Note>
                    Changes save automatically after you pause typing. Other editors’ changes appear
                    here.
                  </Note>
                )}
                {typeof view.draft === 'string' ? (
                  <Stack gap="sm" rowFrom="sm">
                    <Stack gap="xs" place="min-w-0 flex-1">
                      <TextArea
                        ref={input}
                        label={markdown ? 'Your Markdown' : 'Your text'}
                        mono={markdown}
                        rows={12}
                        resize="y"
                        defaultValue={view.draft}
                        readOnly={closing || (view.conflict && view.busy === 'saving')}
                        onChange={event => editor.edit(event.currentTarget.value)}
                        onCompositionStart={() => editor.hold(true)}
                        onCompositionEnd={() => {
                          if (!closing) editor.hold(false)
                        }}
                      />
                    </Stack>
                    {view.conflict && typeof view.latest === 'string' && (
                      <Stack gap="xs" place="min-w-0 flex-1">
                        <TextArea
                          label="Latest saved text"
                          rows={12}
                          resize="y"
                          mono={markdown}
                          readOnly
                          value={view.latest}
                        />
                      </Stack>
                    )}
                  </Stack>
                ) : (
                  <Stack gap="md" divided>
                    {view.conflict && view.latest !== null && typeof view.latest !== 'string' && (
                      <StructuredChanges mine={view.draft} saved={view.latest} />
                    )}
                    <Stack
                      gap="xs"
                      as="fieldset"
                      place="min-w-0"
                      disabled={closing || (view.conflict && view.busy === 'saving')}
                      onCompositionStart={() => editor.hold(true)}
                      onCompositionEnd={() => {
                        if (!closing) editor.hold(false)
                      }}
                    >
                      {view.conflict && <legend>Your draft</legend>}
                      <StructuredDocument
                        key={view.replacement}
                        value={view.draft}
                        onChange={editor.edit}
                        calculation={view.dirty ? null : view.calculation}
                        calculate={!view.dirty ? editor.calculate : undefined}
                      />
                    </Stack>
                    {view.conflict && view.latest !== null && typeof view.latest !== 'string' && (
                      <Stack gap="xs" key={view.version}>
                        <h3 className="font-medium">Latest saved version</h3>
                        <StructuredDocument value={view.latest} />
                      </Stack>
                    )}
                  </Stack>
                )}
                <p role="status" className="text-sm">
                  {view.busy === 'saving' ? 'Saving…' : view.dirty ? 'Unsaved changes' : 'Saved'} ·
                  Version {view.version}
                </p>
                {view.conflict && view.latest === null && (
                  <Note>Saving is paused until the latest version is available for review.</Note>
                )}
                {view.conflict && view.latest !== null && !closing && (
                  <Review
                    key={view.version + '-' + view.edits}
                    view={view}
                    resolve={editor.resolve}
                  />
                )}
                {closing && view.dirty && (
                  <p role="alert">Closing will discard your unsaved changes.</p>
                )}
              </>
            )}
            {view.draft === null && view.busy && <p role="status">Checking document access…</p>}
            <FieldError message={view.error} />
            <FieldError message={copyError} />
            <Row gap="xs" wrap>
              <Button disabled={!!view.busy} onClick={() => void editor.refresh()}>
                Refresh
              </Button>
              {view.draft !== null && <Button onClick={copy}>Save local copy</Button>}
            </Row>
          </>
        )}
      </Stack>
    </TopDialog>
  )
}

function Review({
  view,
  resolve,
}: {
  view: CoeditView
  resolve: ReturnType<typeof coeditSession>['resolve']
}) {
  const [choice, choose] = useState<'mine' | 'theirs' | null>(null)
  return (
    <Stack gap="xs">
      <p role="alert">
        Automatic saving is paused. Compare your draft with the saved version and combine any
        changes you want to keep.
      </p>
      {choice ? (
        <>
          <Note>
            {choice === 'mine'
              ? 'Replace the entire saved document with your draft?'
              : 'Discard your draft and use the latest saved version?'}
          </Note>
          <Row gap="sm" wrap>
            <Button onClick={() => choose(null)}>Cancel</Button>
            <Button
              variant="danger"
              disabled={!!view.busy}
              onClick={() => {
                if (view.draft !== null) void resolve(view.version, view.draft, choice)
                choose(null)
              }}
            >
              {choice === 'mine' ? 'Confirm replacement' : 'Discard my draft'}
            </Button>
          </Row>
        </>
      ) : (
        <Row gap="sm" wrap>
          <Button onClick={() => choose('mine')}>Save my draft</Button>
          <Button onClick={() => choose('theirs')}>Use saved version</Button>
        </Row>
      )}
    </Stack>
  )
}
