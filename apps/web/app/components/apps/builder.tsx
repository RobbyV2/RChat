'use client'

import { useId, useMemo, useState } from 'react'
import { readAppDefinition } from '../../lib/apps/builder'
import { editCollection, reviewUpdate, updateDraft } from '../../lib/apps/builder_edit'
import type { AppDefinition, InstalledApp } from '../../lib/apps/installed'
import type { Migration } from '../../lib/apps/client'
import { templateFile, templateShare } from '../../lib/apps/portable'
import { appTemplates, blankApp, collectionPage, newCollection } from '../../lib/apps/templates'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { useMask } from '../../lib/store'
import { Button, Select, Tab, TextArea, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { CollectionEditor, type ChangeCollection } from './builder_data'
import { BuilderPreview, LayoutEditor } from './builder_preview'
import { Permissions, RuleTester } from './builder_rules'
import { BuilderReview } from './builder_review'
import { FieldGrid } from './view_layout'
import { TemplateImport } from './verified'

interface BuilderProps {
  templatePlace?: string | number
  initial?: AppDefinition
  installation?: Pick<InstalledApp, 'id' | 'revision'>
  preview?: (definition: AppDefinition) => Promise<Migration>
  onSave: (definition: AppDefinition, confirmation?: string) => Promise<void>
  onCancel: () => void
}

const sections = ['Data', 'Rules', 'Layout', 'JSON', 'Templates'] as const
type Section = (typeof sections)[number]

function Templates({
  choose,
  initial,
  place,
}: {
  choose: (definition: AppDefinition) => void
  initial?: AppDefinition
  place: string | number
}) {
  return (
    <Stack gap="md">
      <p>
        {initial
          ? 'Import an update with the same app ID and a newer version.'
          : 'Choose a starting point or import a template.'}{' '}
        Loading one replaces this draft.
      </p>
      <TemplateImport initial={initial} place={place} choose={choose} />
      {!initial && (
        <Button variant="tonal" onClick={() => choose(blankApp())}>
          Start from scratch
        </Button>
      )}
      {!initial && (
        <Grid cols={1} gap="sm" look="@2xl:grid-cols-2">
          {appTemplates.map(app => (
            <Surface key={app.id} pad="md" gap="sm" tone="base" border radius="lg">
              <strong>{app.name}</strong>
              <p className="text-sm text-on-surface-variant">{app.description}</p>
              <Button variant="tonal" place="mt-auto" onClick={() => choose(app)}>
                Use {app.name}
              </Button>
            </Surface>
          ))}
        </Grid>
      )}
    </Stack>
  )
}

export function AppBuilder(props: BuilderProps) {
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const templatePlace = useStore(s => {
    if (props.templatePlace !== undefined) return props.templatePlace
    const dialog = s.activeDialog
    if (dialog?.kind === 'server_settings') return dialog.server
    if (dialog?.kind === 'app_preview') return dialog.dm ?? dialog.server
    return ''
  })
  const [scope, setScope] = useState(() => ({
    session: account.lifetime.sessionMark(),
    generation: 0,
  }))
  const session = account.lifetime.sessionMark()
  if (scope.session !== session) setScope({ session, generation: scope.generation + 1 })
  const key = [
    account.renderKey,
    username,
    scope.generation,
    templatePlace,
    props.initial?.id,
    props.initial?.version,
    props.installation?.id,
    props.installation?.revision,
  ]
  return <Editor key={JSON.stringify(key)} {...props} templatePlace={templatePlace} />
}

function Editor({ initial, preview, onSave, onCancel, templatePlace = '' }: BuilderProps) {
  const id = useId()
  const account = useAccount()
  const current = useConfirmation()
  const mask = useMask()
  const { busy, error, fail, run } = useAction()
  const [section, setSection] = useState<Section>(initial ? 'Data' : 'Templates')
  const [draft, setDraft] = useState(() => (initial ? updateDraft(initial) : appTemplates[0]))
  const [raw, setRaw] = useState<string | null>(null)
  const [index, setIndex] = useState(0)
  const [share, setShare] = useState('')
  const [reviewing, setReviewing] = useState(false)
  const [migration, setMigration] = useState<Migration>()
  const checked = useMemo(() => {
    try {
      const app = readAppDefinition(raw ?? JSON.stringify(draft))
      const changes = initial ? reviewUpdate(initial, app) : []
      return { app, changes }
    } catch (e) {
      return { issue: e instanceof Error ? e.message : 'Check the app definition.' }
    }
  }, [draft, raw, initial])
  const { app, issue, changes } = checked
  const model = raw === null ? draft : app
  const selected = model && index < model.collections.length ? index : 0
  const collection = model?.collections[selected]
  const original =
    model?.collections.findIndex(c => c.name === collection?.name) === selected
      ? initial?.collections.find(c => c.name === collection?.name)
      : undefined
  const page = model?.pages.find(p => p.view.collection === collection?.name)
  const reset = () => {
    setShare('')
    fail(null)
  }
  const edit = (definition: AppDefinition) => {
    reset()
    setDraft(definition)
    setRaw(null)
  }
  const switchTo = (next: Section) => {
    if (next === section) return
    if (raw !== null) {
      if (!app) return
      edit(app)
    }
    if (next === 'JSON') setRaw(JSON.stringify(draft, null, 2))
    setSection(next)
  }
  const change: ChangeCollection = (next, renamed) =>
    edit(editCollection(draft, selected, next, renamed))
  const add = () => {
    let n = draft.collections.length + 1
    while (draft.collections.some(c => c.name === 'items_' + n)) n++
    const c = newCollection('items_' + n, 'Items ' + n)
    setIndex(draft.collections.length)
    edit({
      ...draft,
      collections: [...draft.collections, c],
      pages: [...draft.pages, collectionPage(c)],
    })
  }
  const remove = () => {
    setIndex(0)
    edit({
      ...draft,
      collections: draft.collections.filter((_, i) => selected !== i),
      pages: draft.pages.filter(p => p.view.collection !== collection?.name),
    })
  }
  const download = () =>
    app &&
    run(async () => {
      const file = await templateFile(app)
      if (current() && !sharing(account, current).saveBlob(app.id + '.rchat-app', file))
        throw new Error('Could not save this template on this device.')
    })
  if (reviewing && app)
    return (
      <BuilderReview
        app={app}
        initial={initial}
        changes={changes ?? []}
        migration={migration}
        busy={busy}
        error={error}
        back={() => {
          fail(null)
          setReviewing(false)
        }}
        save={() =>
          void run(async () => {
            if (!current()) throw new Error('Reopen the app builder in the current account.')
            await onSave(app, migration?.confirmation ?? undefined)
            if (current()) setReviewing(false)
          })
        }
      />
    )
  const showTester = section === 'Rules' && !!collection
  const showPreview = section !== 'Templates' && !!app && !!collection && !!page
  return (
    <Stack gap="md" as="fieldset" disabled={busy} look="@container wrap-anywhere" aria-busy={busy}>
      <legend className="text-lg font-medium">{initial ? 'Edit app' : 'Build an app'}</legend>
      <Row role="tablist" aria-label="App builder" gap="xs" wrap>
        {sections.map(tab => (
          <Tab
            key={tab}
            id={id + tab}
            aria-controls={id + 'panel'}
            selected={section === tab}
            disabled={section !== tab && raw !== null && !app}
            onClick={() => switchTo(tab)}
          >
            {tab}
          </Tab>
        ))}
      </Row>
      {issue && (
        <p role="status" className="text-error wrap-anywhere">
          <Masked text={issue} />
        </p>
      )}
      {app?.signals?.length ? (
        <p>
          Signals reach members who open live signals and pass the receive rule. They expire after
          five seconds.
        </p>
      ) : null}
      <Grid
        cols={1}
        gap="md"
        align="start"
        look={showTester || showPreview ? '@2xl:grid-cols-2' : undefined}
      >
        <Stack
          as="section"
          role="tabpanel"
          id={id + 'panel'}
          aria-labelledby={id + section}
          gap="md"
          place="min-w-0"
        >
          {section === 'Templates' && (
            <Templates
              place={templatePlace}
              initial={initial}
              choose={definition => {
                edit(definition)
                setIndex(0)
                setSection('Data')
              }}
            />
          )}
          {section === 'Data' && (
            <>
              <FieldGrid>
                <TextField
                  label="App name"
                  value={draft.name}
                  onChange={e => edit({ ...draft, name: e.target.value })}
                />
                <TextField
                  label="Author name"
                  value={draft.author.name}
                  onChange={e =>
                    edit({ ...draft, author: { ...draft.author, name: e.target.value } })
                  }
                />
                <TextField
                  label="App ID"
                  value={draft.id}
                  disabled={!!initial}
                  maxLength={40}
                  onChange={e => edit({ ...draft, id: e.target.value })}
                />
                <TextField
                  label="Version"
                  value={draft.version}
                  onChange={e => edit({ ...draft, version: e.target.value })}
                />
              </FieldGrid>
              <TextArea
                label="Description"
                value={draft.description ?? ''}
                rows={2}
                onChange={e => edit({ ...draft, description: e.target.value || undefined })}
              />
            </>
          )}
          {section === 'JSON' && (
            <>
              <TextArea
                label="App definition JSON"
                value={raw ?? ''}
                wrong={!!issue}
                rows={22}
                mono
                autoComplete="off"
                spellCheck={false}
                resize="y"
                onChange={e => {
                  reset()
                  setRaw(e.target.value)
                }}
              />
              <Row gap="xs" wrap>
                <Button disabled={!app} onClick={() => setRaw(JSON.stringify(app, null, 2))}>
                  Format JSON
                </Button>
                <Button
                  onClick={() => {
                    reset()
                    setRaw(null)
                    setSection('Data')
                  }}
                >
                  Discard JSON edits
                </Button>
              </Row>
            </>
          )}
          {section !== 'Templates' && model && (
            <Select
              label="Collection"
              value={selected}
              onChange={e => setIndex(Number(e.target.value))}
            >
              {model.collections.map((c, i) => (
                <option key={i} value={i}>
                  {mask(c.label || c.name)} ({mask(c.name)})
                </option>
              ))}
            </Select>
          )}
          {section === 'Data' && (
            <>
              <Button
                variant="tonal"
                onClick={add}
                disabled={draft.collections.length >= 64 || draft.pages.length >= 64}
              >
                Add collection
              </Button>
              {collection && (
                <CollectionEditor
                  key={selected}
                  collection={collection}
                  collections={draft.collections}
                  original={original}
                  change={change}
                  remove={!original && draft.collections.length > 1 ? remove : undefined}
                />
              )}
            </>
          )}
          {section === 'Rules' && collection && (
            <Permissions
              key={selected}
              collection={collection}
              roles={draft.roles ?? []}
              original={original}
              setRoles={roles => edit({ ...draft, roles })}
              privileges={draft.privileges}
              setPrivileges={privileges => edit({ ...draft, privileges })}
              change={change}
            />
          )}
          {section === 'Layout' && collection && (
            <LayoutEditor
              collection={collection}
              page={page}
              change={next =>
                edit({
                  ...draft,
                  pages: page
                    ? draft.pages.map(p => (p === page ? next : p))
                    : [...draft.pages, next],
                })
              }
            />
          )}
        </Stack>
        <Stack gap="md" look="empty:hidden">
          {showTester && (
            <RuleTester
              collection={collection}
              roles={draft.roles ?? []}
              privileges={draft.privileges}
            />
          )}
          {showPreview && <BuilderPreview app={app} collection={collection} page={page} />}
        </Stack>
      </Grid>
      {section !== 'Templates' && (
        <>
          <Row gap="sm" wrap>
            <Button disabled={!app} onClick={() => void download()}>
              Export .rchat-app
            </Button>
            <Button
              disabled={!app}
              onClick={() =>
                app &&
                void run(async () => {
                  const text = await templateShare(app)
                  if (current()) setShare(text)
                })
              }
            >
              Make share string
            </Button>
          </Row>
          {share && (
            <TextArea
              label="Copy this app share string"
              readOnly
              rows={3}
              code
              value={share}
              onFocus={e => e.target.select()}
            />
          )}
        </>
      )}
      {error && (
        <p role="alert" className="text-error wrap-anywhere">
          <Masked text={error} />
        </p>
      )}
      <Row gap="sm" wrap justify="end">
        <Button size="md" onClick={onCancel}>
          Cancel
        </Button>
        {section !== 'Templates' && (
          <Button
            variant="filled"
            size="md"
            disabled={!app}
            onClick={() => {
              fail(null)
              if (!app) return
              if (!preview) {
                setReviewing(true)
                return
              }
              void run(async () => {
                const next = await preview(app)
                if (!current()) return
                setMigration(next)
                setReviewing(true)
              })
            }}
          >
            {initial ? 'Review update' : 'Review installation'}
          </Button>
        )}
      </Row>
    </Stack>
  )
}
