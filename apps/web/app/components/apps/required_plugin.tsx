'use client'

import { useEffect, useRef, useState, type ReactNode } from 'react'
import web from '../../../package.json'
import { currentWorkspace } from '../../lib/apps/client'
import type { AppClient, InstalledApp } from '../../lib/apps/installed'
import { recordViewer } from '../../lib/apps/record_tools'
import {
  connectRequiredPlugin,
  pluginServices,
  PluginFileNeeded,
  requiredPluginState,
  type PluginView,
  type RequiredPluginManifest,
  type RequiredPluginSession,
} from '../../lib/apps/required_plugin'
import { workspaceTarget } from '../../lib/apps/workspace_visit'
import { ask, ops, sendTo } from '../../lib/asks'
import { client as accounts } from '../../lib/client/client'
import { useAccount, useStore } from '../../lib/client/react'
import { blobs, device, inShell } from '../../lib/platform'
import { PLUGIN_STORE_KEY } from '../../lib/plugins/registry'
import { policyOf } from '../../lib/policy'
import { appAccessScreen, AppSurfaceAccess } from '../app_surface_access'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { pluginPermissionScreen } from '../plugin_permissions'
import { PluginList } from '../settings/plugin_list'
import { Masked } from '../ui'
import { appSummary } from './view_layout'

interface Props {
  app: InstalledApp
  client: AppClient
  surface?: string
  children?: ReactNode
}

// Only fixed host rules enter the permission dialogs' closed shadow roots.
function prompts() {
  const sheet = new CSSStyleSheet()
  sheet.replaceSync(`
    :host { color-scheme: light dark; font: 1rem/1.5 system-ui; }
    * { box-sizing: border-box; min-inline-size: 0; }
    dialog { width: min(32rem, 92vw); max-height: 85dvh; padding: .75rem; overflow: auto;
      overscroll-behavior: contain; overflow-wrap: anywhere;
      border: 1px solid GrayText; border-radius: 1rem; color: CanvasText; background: Canvas; }
    dialog::backdrop { background: rgb(0 0 0 / 55%); }
    dialog[open], .flex { display: flex; gap: .5rem; }
    dialog[open], .flex-col { flex-direction: column; }
    .flex-wrap { flex-wrap: wrap; justify-content: end; }
    .shrink-0 { flex-shrink: 0; }
    .min-h-0 { min-height: 0; }
    .overflow-y-auto { overflow: auto; overscroll-behavior: contain; scroll-padding: .5rem; }
    dialog > .overflow-y-auto { padding: .25rem; }
    .overflow-y-auto .overflow-y-auto { min-height: min(5rem, 25dvh); }
    .whitespace-pre-wrap { white-space: pre-wrap; }
    h2, h3, p, fieldset { margin: 0; }
    h2 { font-size: 1.25rem; }
    h3 { font-size: 1rem; }
    legend { max-width: 100%; }
    button, label, summary { min-height: 44px; cursor: pointer; }
    button { font: inherit; padding: .5rem 1rem; max-width: 100%; }
    button:disabled { cursor: not-allowed; }
    label { align-items: center; }
    input[type=checkbox] { width: 1.25rem; height: 1.25rem; margin: .25rem; }
    /* This root uses native checkboxes. The light DOM's decorative check has no state here. */
    [data-choice-mark] { display: none; }
    :focus-visible { outline: 2px solid Highlight; outline-offset: 2px; }
    summary:focus-visible { outline-offset: -2px; }
  `)
  const permission = pluginPermissionScreen([sheet])
  const access = appAccessScreen([sheet])
  return { permission, access }
}

function PluginContent({
  view,
  run,
  busy,
}: {
  view: PluginView
  run: (handler: string) => void
  busy: boolean
}) {
  if (view.type === 'text')
    return (
      <p className="min-w-0 whitespace-pre-wrap wrap-anywhere">
        <Masked text={view.text} />
      </p>
    )
  if (view.type === 'button')
    return (
      <Button
        size="md"
        variant="tonal"
        place="max-w-full"
        disabled={busy || view.disabled}
        onClick={event => {
          if (event.nativeEvent.isTrusted) run(view.on)
        }}
      >
        <Masked text={view.label} />
      </Button>
    )
  const contents = view.children.map((child, i) => (
    <PluginContent key={i} view={child} run={run} busy={busy} />
  ))
  return view.type === 'row' ? (
    <Row gap="sm" wrap>
      {contents}
    </Row>
  ) : (
    <Stack gap="sm">{contents}</Stack>
  )
}

function Connected({ session }: { session: RequiredPluginSession }) {
  const [view, setView] = useState(session.view)
  const [busy, setBusy] = useState(false)
  const run = async (handler: string) => {
    if (busy) return
    setBusy(true)
    try {
      setView(await session.action(handler))
    } catch {
      session.stop()
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="sm">
      <AppSurfaceAccess controls={session.controls} />
      <Surface as="section" border pad="md" gap="sm" tone="low" aria-label="Plugin content">
        <p className="text-sm text-on-surface-variant">Plugin · {session.controls.plugin.id}</p>
        <PluginContent view={view} busy={busy} run={handler => void run(handler)} />
      </Surface>
    </Stack>
  )
}

export function RequiredPlugin(props: Props) {
  const owner = useAccount()
  const { app } = props
  const requirement = app.definition.requires?.plugin
  if (!requirement) return props.children
  const key = JSON.stringify([
    owner.renderKey,
    owner.id,
    app.id,
    app.revision,
    requirement,
    props.surface,
  ])
  return <Gate {...props} key={key} requirement={requirement} />
}

function Gate({
  app,
  client,
  surface,
  requirement,
  children,
}: Props & { requirement: RequiredPluginManifest }) {
  const owner = useAccount()
  const lifetime = owner.lifetime.sessionMark()
  const username = useStore(s => s.me?.username)
  const enabled = useStore(
    s => !s.policyPending && s.settings.workspace_apps && policyOf(s)?.values.plugins === true
  )
  const [bridge, setBridge] = useState<ReturnType<typeof prompts>>()
  const [connection, setConnection] = useState<RequiredPluginSession>()
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [needsFile, setNeedsFile] = useState(false)
  const [file, setFile] = useState<File>()
  const [status, setStatus] = useState<ReturnType<typeof requiredPluginState>>()
  const work = useRef<AbortController | null>(null)
  const services = surface ? [surface] : pluginServices(app)
  const browser = !inShell()

  useEffect(() => {
    if (!browser || !username || lifetime.aborted) return
    const store = device()
    const refresh = () => setStatus(requiredPluginState(requirement, { device: store }))
    refresh()
    return store.watch?.(PLUGIN_STORE_KEY, refresh)
  }, [browser, username, lifetime, requirement])

  useEffect(() => {
    if (!enabled || !browser || !username || lifetime.aborted) return
    let screens: ReturnType<typeof prompts>
    try {
      screens = prompts()
    } catch {
      setError('This browser cannot show the protected plugin permission dialogs.')
      return
    }
    setBridge(screens)
    const unsubscribe = accounts.subscribe(() => {
      if (!accounts.canWritePage(owner)) work.current?.abort()
    })
    return () => {
      work.current?.abort()
      unsubscribe()
      screens.permission.dispose()
      screens.access.dispose()
    }
  }, [enabled, browser, username, lifetime, owner, requirement])

  const connect = async (service: string) => {
    if (!username || !bridge || busy || work.current || lifetime.aborted) return
    const controller = new AbortController()
    work.current = controller
    const closed = AbortSignal.any([lifetime, controller.signal])
    const target = workspaceTarget(owner, username, app)
    const allowed = () => {
      const state = owner.store.getState()
      return (
        accounts.canWritePage(owner) &&
        owner.lifetime.sessionMark() === lifetime &&
        recordViewer(state, app, owner.time.now()) === username &&
        !state.policyPending &&
        policyOf(state)?.values.plugins === true
      )
    }
    const off = owner.store.subscribe(() => {
      if (!allowed()) controller.abort()
    })
    const done = () => {
      off()
      if (work.current !== controller) return
      work.current = null
      setBusy(false)
      setConnection(undefined)
      setFile(undefined)
      setStatus(requiredPluginState(requirement, { device: device() }))
    }
    closed.addEventListener('abort', done, { once: true })
    setBusy(true)
    setError('')
    try {
      // The workspace owns the visit. Disconnecting a plugin only ends its
      // own session, and reconnecting still requires fresh plugin consent.
      if (closed.aborted || !allowed() || !owner.viewing.canView(target)) return controller.abort()
      const live = await connectRequiredPlugin(
        {
          app,
          service,
          target,
          viewing: owner.viewing,
          closed,
          allowed,
          device: device(),
          archives: blobs(),
          clock: owner.time,
          inspection: {
            appVersion: web.version,
            hooks: new Set(),
            sharedHost: () => true,
            blockedKeys: new Set(),
            source: null,
          },
          currentApp: signal => currentWorkspace(owner, app, signal),
          records: {
            ...client,
            get: (app, id, signal) =>
              sendTo(owner, ask.call(ops.app_record, { path: { app, id }, signal })),
          },
          signals: () => policyOf(owner.store.getState())?.values.plugin_signals === true,
          permissions: bridge.permission.present,
          consent: bridge.access.present,
        },
        file
      )
      if (closed.aborted) return live.stop()
      live.controls.subscribe(() => {
        if (live.controls.snapshot().status === 'closed') controller.abort()
      })
      setBusy(false)
      setFile(undefined)
      setNeedsFile(false)
      setConnection(live)
    } catch (cause) {
      if (closed.aborted) return
      if (cause instanceof PluginFileNeeded) setNeedsFile(true)
      setError(
        cause instanceof PluginFileNeeded
          ? cause.message
          : 'Could not connect. Check the package, exported service and permissions, then try again.'
      )
      controller.abort()
    }
  }

  const optional = requirement.optional === true
  const pick = status === 'missing' || (status === 'installed' && needsFile)
  const ready = status === 'installed' || status === 'missing'
  const connected = enabled && browser && connection
  return (
    <Stack gap="sm" look="wrap-anywhere">
      {bridge && (
        <>
          <bridge.permission.Dialog fullAccess={false} />
          <bridge.access.Dialog />
        </>
      )}
      {connected ? (
        <Connected session={connected} />
      ) : (
        <Surface as="section" pad="md" gap="sm" tone="low" border>
          <h4 className="font-medium">
            {optional ? 'Optional plugin' : 'Required plugin'} · <bdi>{requirement.id}</bdi> (
            {requirement.version})
          </h4>
          <p>
            <Masked text={requirement.reason} />
          </p>
          {requirement.repo && (
            <p className="text-sm">
              Suggested source · <Masked text={requirement.repo} />
            </p>
          )}
          {!browser ? (
            <p>Open this app in a browser to use the plugin.</p>
          ) : !enabled ? (
            <p>Plugins are unavailable for this account.</p>
          ) : !ready ? (
            <p role="status">
              {status === 'disabled'
                ? 'The installed plugin is disabled.'
                : status === 'incompatible'
                  ? 'The installed version is incompatible.'
                  : status === 'ungranted'
                    ? 'The installed plugin lacks permission to add panels.'
                    : 'Checking installed plugins…'}
            </p>
          ) : (
            <>
              {pick && (
                <Stack as="label" gap="xs">
                  Choose a trusted local .rchat-plugin package
                  <TextField
                    named="outside"
                    type="file"
                    accept=".rchat-plugin"
                    disabled={busy}
                    onChange={event => {
                      setFile(event.target.files?.[0])
                      event.target.value = ''
                      setError('')
                    }}
                  />
                  {file && (
                    <span className="text-sm">
                      <Masked text={file.name} />
                    </span>
                  )}
                </Stack>
              )}
              <p className="text-sm text-on-surface-variant">
                Only connect plugins you trust. The app checks the ID and version, but anyone can
                use that ID. Review the permissions and signing key before connecting.
              </p>
              <Row gap="sm" wrap>
                {busy ? (
                  <Button onClick={() => work.current?.abort()}>Cancel</Button>
                ) : (
                  services.map(service => (
                    <Button
                      key={service}
                      variant="tonal"
                      place="max-w-full"
                      disabled={!bridge || (pick && !file)}
                      onClick={event => {
                        if (event.nativeEvent.isTrusted) void connect(service)
                      }}
                    >
                      {status === 'missing' ? 'Install and connect' : 'Connect'} · {service}
                    </Button>
                  ))
                )}
              </Row>
            </>
          )}
          {error && (
            <p role="alert" className="text-sm text-error">
              {error}
            </p>
          )}
        </Surface>
      )}
      {browser && !busy && status && status !== 'missing' && (
        <details>
          <summary className={appSummary}>Manage installed plugin</summary>
          <Stack gap="sm">
            <p className="text-sm">
              These changes apply to every app using this plugin on this device.
            </p>
            <PluginList
              only={requirement.id}
              blocked={!enabled}
              onChange={() => {
                work.current?.abort()
                setFile(undefined)
                setNeedsFile(false)
                setError('')
                setStatus(requiredPluginState(requirement, { device: device() }))
              }}
            />
          </Stack>
        </details>
      )}
      {(optional || connected) && children}
    </Stack>
  )
}
