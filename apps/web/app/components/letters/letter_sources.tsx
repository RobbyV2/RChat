'use client'

import { lazy, Suspense, useEffect, useState, useSyncExternalStore, type ReactNode } from 'react'
import { Fingerprint, Mail } from 'lucide-react'
import { useAccountIdentities, P2pProvider } from '../../lib/client/p2p_react'
import { useStore } from '../../lib/store'
import type { P2pApp } from '../../lib/p2p/app/runtime'
import { p2pName, personCalled } from '../../lib/names'
import { Badge, Chip } from '../controls'
import { Surface } from '../layout'
import { Name, useNameLabels } from '../name'

const PeerLetters = lazy(() => import('../p2p/p2p_letters'))

function Unread({ count }: { count: number }) {
  return count > 0 ? (
    <Badge tone="primary" place="shrink-0">
      {count}
      <span className="sr-only">{count === 1 ? ' unread letter' : ' unread letters'}</span>
    </Badge>
  ) : null
}

function IdentityChoice({
  app,
  selected,
  pick,
  expanded,
}: {
  app: P2pApp
  selected: boolean
  pick: () => void
  expanded: boolean
}) {
  const name = app.useP2p(s => s.name)
  const owner = app.useP2p(s => s.me)
  const elsewhere = app.useP2p(s => s.reader || s.elsewhere)
  const letters = elsewhere ? null : app.p2p.letters()
  const [count, setCount] = useState(0)
  const say = useNameLabels()
  useEffect(() => {
    let version = 0
    setCount(0)
    if (!letters || !owner) return
    const update = () => {
      const request = ++version
      void letters.unread().then(
        n => {
          if (request === version) setCount(n)
        },
        () => {
          if (request === version) setCount(0)
        }
      )
    }
    update()
    const off = letters.subscribe(update)
    return () => {
      version++
      off()
    }
  }, [owner, letters])
  return (
    <Chip plain icon={Fingerprint} on={selected} onClick={pick} place="shrink-0">
      <span className="min-w-0 truncate">
        P2P · <Name of={p2pName(name || app.localId, true)} />
      </span>
      {expanded && owner && !say.hiding && (
        <span className="shrink-0 font-mono text-xs">
          <span className="sr-only">Key starting with </span>
          {owner.slice(0, 7)}
        </span>
      )}
      <Unread count={count} />
    </Chip>
  )
}

interface SourcesProps {
  children: ReactNode
  expanded?: boolean
  accountUnread?: number
  composeIntent?: number
}

// Each source mounts its own editor. A command addressed to the hosted account
// switches sources without replacing an editor already open on that account.
export function LetterSources({
  children,
  expanded = false,
  accountUnread = 0,
  composeIntent = 0,
}: SourcesProps) {
  const apps = useAccountIdentities()
  const username = useStore(s => (s.settings.p2p && !s.guest ? s.me?.username : undefined))
  const [selected, select] = useState<{ app: P2pApp; owner: string | null } | null>(null)
  // A parked identity still has a local slot. Stop displaying it immediately on
  // disable, replacement, or a change of the key associated with that slot.
  const snapshot = () =>
    apps
      .map(a => {
        const s = a.useP2p.getState()
        return s.enabled && s.account === username ? '1' + (s.me ?? '') : '0'
      })
      .join(',')
  const enabled = useSyncExternalStore(
    notify => {
      const off = apps.map(a => a.useP2p.subscribe(notify))
      return () => off.forEach(stop => stop())
    },
    snapshot,
    snapshot
  ).split(',')
  const live = username ? apps.filter((_, i) => enabled[i]?.startsWith('1')) : []
  const app =
    !composeIntent &&
    selected &&
    live.includes(selected.app) &&
    selected.app.useP2p.getState().me === selected.owner
      ? selected.app
      : null
  useEffect(() => {
    if (selected && !app) select(null)
  }, [app, selected])
  return (
    <>
      {!!live.length && (
        <Surface
          tone={expanded ? 'lowest' : 'plain'}
          row
          gap="xs"
          pad="sm"
          radius="none"
          place="min-w-0 shrink-0 overflow-x-auto overscroll-x-contain"
          role="group"
          aria-label="Letter mailbox"
        >
          <Chip plain icon={Mail} on={!app} onClick={() => select(null)} place="shrink-0">
            <span className="min-w-0 truncate">
              Account
              {expanded && username && (
                <>
                  {' '}
                  · <Name of={personCalled(username, null, true)} />
                </>
              )}
            </span>
            <Unread count={accountUnread} />
          </Chip>
          {live.map(item => (
            <IdentityChoice
              key={item.localId + ':' + item.useP2p.getState().me}
              app={item}
              selected={app === item}
              expanded={expanded}
              pick={() => select({ app: item, owner: item.useP2p.getState().me })}
            />
          ))}
        </Surface>
      )}
      {app ? (
        <P2pProvider key={app.localId} identity={app}>
          <Suspense fallback={<p role="status">Opening P2P letters…</p>}>
            <PeerLetters expanded={expanded} />
          </Suspense>
        </P2pProvider>
      ) : (
        children
      )}
    </>
  )
}
