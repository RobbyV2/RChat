'use client'

import { useCallback, useLayoutEffect, useMemo, useState } from 'react'
import { AppWindow, Download, Plus, RefreshCw } from 'lucide-react'
import { appClient, installedApps } from '../../lib/apps/client'
import type { AppDefinition, InstalledApp } from '../../lib/apps/installed'
import { templateFile } from '../../lib/apps/portable'
import { dmAppLocked, workspaceUser } from '../../lib/apps/record_tools'
import { visitWorkspace, workspaceTarget } from '../../lib/apps/workspace_visit'
import { client as accounts } from '../../lib/client/client'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import type { ViewingTarget } from '../../lib/viewing'
import { Button } from '../controls'
import { FirstLine, Row, Stack, Surface } from '../layout'
import { Loaded, useAccountWork, useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { AppBuilder } from './builder'
import { AppRecords } from './records'
import { AppSignals } from './signals'
import { AppExchange } from './exchange'
import { Storage } from './storage'
import { ClaimAccess } from './sharing'
import { AppLinksPanel } from './app_links'
import { AppActions } from './actions'
import { RequiredPlugin } from './required_plugin'
import { RemoteJoin } from './remote'
import { RemoteOwner } from './remote_owner'

type View =
  { kind: 'list' } | { kind: 'add' } | { kind: 'edit' | 'open' | 'remove' | 'rollback'; id: number }

export function Workspace({ server, appId }: { server: string | number; appId?: number }) {
  const owner = useAccount()
  const viewer = useStore(workspaceUser)
  const enabled = useStore(s => s.settings.workspace_apps === true)
  const dm = useStore(s =>
    typeof server === 'number' ? s.dms.find(d => d.id === server && !d.closed) : null
  )
  const member = useStore(
    s => typeof server === 'string' && s.me?.servers.some(item => item.name === server)
  )
  const sealed = useStore(s => typeof server === 'string' && s.servers[server]?.seal?.on)
  const locked = useStore(s => typeof server === 'number' && dmAppLocked(s, server))
  if (!viewer || (!member && !dm)) return <p>This conversation is no longer available.</p>
  const key = JSON.stringify([owner.renderKey, server, viewer])
  if (typeof server === 'number') {
    const available = enabled && !locked && !dm?.seal?.on
    return <PrivatePanel key={key + ':' + available} id={server} available={available} />
  }
  if (!enabled) return <p>Workspace apps are off on this site.</p>
  if (sealed) return <p>Apps are unavailable in encrypted servers.</p>
  return <Panel key={key + ':' + appId} server={server} appId={appId} />
}

function PrivatePanel({ id, available }: { id: number; available: boolean }) {
  const [accepted, accept] = useState(false)
  const [removing, confirm] = useState(false)
  const [cleared, done] = useState(false)
  const owner = useAccount()
  const current = useConfirmation()
  const { busy, run, error } = useAction()
  const clear = () =>
    void run(async () => {
      if (!current()) return
      await appClient(owner, id).clearDm()
      if (current()) {
        confirm(false)
        accept(false)
        done(true)
      }
    })
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <p>
        Apps in this DM store their contents on the server without end-to-end encryption. Either
        participant can manage or permanently remove an app.
      </p>
      {cleared && <p role="status">All apps were removed. You can now turn on encryption.</p>}
      {removing ? (
        <Surface tone="low" border pad="md" gap="sm">
          <p>
            Permanently delete every app in this DM for both people, including all records,
            documents and history? Your messages will stay. This cannot be undone.
          </p>
          <Row gap="sm" wrap>
            <Button disabled={busy} onClick={() => confirm(false)}>
              Cancel
            </Button>
            <Button disabled={busy} variant="danger" onClick={clear}>
              Delete all app data
            </Button>
          </Row>
          {error && <p role="alert">{error}</p>}
        </Surface>
      ) : !available ? (
        <p>
          Apps cannot open while encryption is selected or apps are turned off. Remove any installed
          apps here before you turn on DM encryption.
        </p>
      ) : accepted ? (
        <Panel server={id} />
      ) : (
        <Button
          variant="filled"
          size="md"
          onClick={() => {
            done(false)
            accept(true)
          }}
        >
          Continue to unencrypted apps
        </Button>
      )}
      {!removing && !cleared && (
        <Button size="md" place="self-start" variant="text" onClick={() => confirm(true)}>
          Remove all DM apps
        </Button>
      )}
    </Stack>
  )
}

// A remembered app can be forgotten from the list without reopening it.
function ForgetApproval({ app }: { app: InstalledApp }) {
  const owner = useAccount()
  const username = useStore(workspaceUser)
  const target = username && workspaceTarget(owner, username, app)
  const allowed = owner.viewing.useViewing(() => !!target && !!owner.viewing.canView(target))
  if (!target || !allowed) return null
  return (
    <Button size="md" variant="text" onClick={() => owner.viewing.forgetViewing(target)}>
      Forget app approval
    </Button>
  )
}

function OpenApp({
  app,
  client,
  exit,
}: {
  app: InstalledApp
  client: ReturnType<typeof appClient>
  exit: (error?: string, refresh?: boolean) => void
}) {
  const owner = useAccount()
  const [target, ready] = useState<ViewingTarget>()
  const [stamp, updated] = useState(0)
  useLayoutEffect(() => {
    ready(undefined)
    const visit = visitWorkspace(owner, app, client, ready, exit)
    const refresh = () => {
      if (!document.hidden) void visit.refresh()
    }
    const stop = owner.time.every(20000, refresh)
    const off = accounts.subscribe(() => {
      if (accounts.shown() !== owner || owner.mode !== 'shown') {
        visit.close()
        exit()
      }
    })
    document.addEventListener('visibilitychange', refresh)
    window.addEventListener('focus', refresh)
    window.addEventListener('online', refresh)
    return () => {
      off()
      stop()
      visit.close()
      document.removeEventListener('visibilitychange', refresh)
      window.removeEventListener('focus', refresh)
      window.removeEventListener('online', refresh)
    }
  }, [app, client, owner, exit])

  const refresh = () => updated(n => n + 1)
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Row gap="sm" wrap>
        <Button size="md" onClick={() => exit()}>
          All apps
        </Button>
        <h3 className="min-w-0 grow basis-40 font-medium">
          <Masked text={app.definition.name} />
        </h3>
        {target && <ForgetApproval app={app} />}
      </Row>
      {target && owner.viewing.canView(target) ? (
        <RequiredPlugin app={app} client={client.records}>
          <Storage app={app} refresh={() => exit(undefined, true)} />
          <AppLinksPanel app={app} />
          <RemoteOwner app={app} />
          <ClaimAccess app={app} refresh={refresh} />
          <AppExchange app={app} />
          <AppActions app={app} client={client.records} refresh={refresh} />
          <AppSignals app={app} client={client.records} />
          <AppRecords key={stamp} app={app} client={client.records} />
        </RequiredPlugin>
      ) : (
        <p role="status">Opening app…</p>
      )}
    </Stack>
  )
}

function Panel({ server, appId }: { server: string | number; appId?: number }) {
  const owner = useAccount()
  const session = owner.lifetime.sessionMark()
  const client = useMemo(() => appClient(owner, server), [owner, server, session])
  const [load, source] = useAccountWork(
    (account, signal) => installedApps(account, server, signal),
    [server]
  )
  const [view, show] = useState<View>(
    appId && typeof server === 'string' ? { kind: 'open', id: appId } : { kind: 'list' }
  )
  const { busy, run, error, fail } = useAction()
  const current = useConfirmation()
  const exit = useCallback(
    (message?: string, refresh = !!message) => {
      show({ kind: 'list' })
      fail(message ?? null)
      if (refresh) source.refresh()
    },
    [fail, source]
  )
  const list = () => exit()
  const save =
    (existing?: InstalledApp) => async (definition: AppDefinition, confirmation?: string) => {
      const app = existing
        ? await client.update(existing, { definition, confirmation })
        : await client.install(definition)
      if (!current()) return
      source.change(value => ({
        ...value,
        apps: [...value.apps.filter(a => a.id !== app.id), app].sort((a, b) => a.id - b.id),
      }))
      show(
        app.state === 'on' && typeof server === 'string'
          ? { kind: 'open', id: app.id }
          : { kind: 'list' }
      )
    }
  const change = (work: () => Promise<unknown>) =>
    void run(async () => {
      await work()
      if (current()) {
        list()
        source.refresh()
      }
    })
  const download = (app: InstalledApp) =>
    void run(async () => {
      const blob = await templateFile(app.definition)
      if (current() && !sharing(owner, current).saveBlob(app.definition.id + '.rchat-app', blob))
        throw new Error('Could not save this template.')
    })

  return (
    <Loaded load={load} what="workspace apps">
      {value => {
        const selected = 'id' in view ? value.apps.find(a => a.id === view.id) : undefined
        if (view.kind === 'add' && value.canManage)
          return <AppBuilder templatePlace={server} onSave={save()} onCancel={list} />
        if (view.kind === 'edit' && selected?.can_manage)
          return (
            <AppBuilder
              templatePlace={server}
              initial={selected.definition}
              installation={selected}
              preview={definition => client.migration(selected, definition)}
              onSave={save(selected)}
              onCancel={list}
            />
          )
        if (view.kind === 'open' && selected?.state === 'on')
          return (
            <OpenApp
              key={selected.id + ':' + selected.revision}
              app={selected}
              client={client}
              exit={exit}
            />
          )
        return (
          <Stack gap="sm" look="wrap-anywhere">
            <Row gap="sm" wrap>
              <h3 className="min-w-0 grow basis-40 font-medium">Workspace apps</h3>
              <Row gap="xs" wrap>
                <Button
                  size="md"
                  icon={RefreshCw}
                  disabled={busy}
                  onClick={() => {
                    list()
                    source.refresh()
                  }}
                >
                  Refresh
                </Button>
                {value.canManage && (
                  <Button
                    size="md"
                    icon={Plus}
                    variant="filled"
                    disabled={busy}
                    onClick={() => show({ kind: 'add' })}
                  >
                    Add app
                  </Button>
                )}
              </Row>
            </Row>
            {typeof server === 'string' && <RemoteJoin />}
            {error && (
              <p role="alert" className="text-sm text-error">
                {error}
              </p>
            )}
            {view.kind === 'open' && (
              <p role="status">The requested app is no longer available. Choose another app.</p>
            )}
            {!value.apps.length && !value.unsupported.length && (
              <p className="text-sm text-on-surface-variant">
                {value.canManage
                  ? 'Start with a template, create your own app or import a template.'
                  : 'No apps are available in this server.'}
              </p>
            )}
            {!!value.unsupported.length && (
              <p role="status">Some apps use features this client cannot open.</p>
            )}
            {value.apps.map(app => {
              const { id, state, definition, can_manage } = app
              const active = state === 'on'
              const removed = state === 'removed'
              const confirm =
                selected === app &&
                (view.kind === 'remove' || view.kind === 'rollback') &&
                can_manage
              return (
                <Surface key={id} as="section" pad="md" gap="sm" radius="lg" border tone="low">
                  <Row gap="sm" align="start">
                    <FirstLine>
                      <AppWindow size={18} aria-hidden />
                    </FirstLine>
                    <Stack gap="2xs" place="flex-1">
                      <h4 className="font-medium">
                        <Masked text={definition.name} />
                      </h4>
                      <span className="text-sm text-on-surface-variant">
                        v{definition.version} · <Masked text={definition.author.name} /> ·
                        Unverified
                      </span>
                      {!active && (
                        <span className="text-sm font-medium">
                          {removed ? 'Removed' : 'Paused'}
                        </span>
                      )}
                    </Stack>
                  </Row>
                  {definition.description && (
                    <p className="text-sm">
                      <Masked text={definition.description} />
                    </p>
                  )}
                  {confirm ? (
                    <Stack gap="sm">
                      <p>
                        {view.kind === 'remove'
                          ? app.dm != null
                            ? 'Permanently remove this app and all its records and document history for both people? This cannot be undone.'
                            : 'Remove this app for everyone? A manager can restore it for 30 days. After that its records and document versions will be deleted.'
                          : 'Restore the previous definition? This replaces the current definition and cannot be undone.'}
                      </p>
                      <Row gap="sm" wrap>
                        <Button size="md" disabled={busy} onClick={list}>
                          Cancel
                        </Button>
                        <Button
                          size="md"
                          disabled={busy}
                          variant="filled"
                          onClick={() =>
                            change(() =>
                              view.kind === 'remove'
                                ? client.remove(app)
                                : client.update(app, { rollback: true })
                            )
                          }
                        >
                          {view.kind === 'remove' ? 'Remove app' : 'Restore definition'}
                        </Button>
                      </Row>
                    </Stack>
                  ) : (
                    <Row gap="sm" wrap>
                      {active && (
                        <Button
                          size="md"
                          disabled={busy}
                          variant="filled"
                          onClick={() => show({ kind: 'open', id })}
                        >
                          Open
                        </Button>
                      )}
                      <ForgetApproval app={app} />
                      {can_manage && (
                        <>
                          {!removed && (
                            <Button
                              size="md"
                              disabled={busy}
                              onClick={() => show({ kind: 'edit', id })}
                            >
                              Edit
                            </Button>
                          )}
                          <Button
                            size="md"
                            disabled={busy}
                            onClick={() =>
                              change(() => client.update(app, { state: active ? 'paused' : 'on' }))
                            }
                          >
                            {active ? 'Pause' : removed ? 'Undo removal' : 'Resume'}
                          </Button>
                          <Button
                            size="md"
                            icon={Download}
                            disabled={busy}
                            onClick={() => download(app)}
                          >
                            Save template
                          </Button>
                          {!removed && app.rollback && (
                            <Button
                              size="md"
                              disabled={busy}
                              onClick={() => show({ kind: 'rollback', id })}
                            >
                              Roll back
                            </Button>
                          )}
                          {!removed && (
                            <Button
                              size="md"
                              disabled={busy}
                              onClick={() => show({ kind: 'remove', id })}
                            >
                              Remove
                            </Button>
                          )}
                        </>
                      )}
                    </Row>
                  )}
                </Surface>
              )
            })}
          </Stack>
        )
      }}
    </Loaded>
  )
}
