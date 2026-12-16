'use client'

import { useMemo, useState, useSyncExternalStore, type ReactNode } from 'react'
import { homeActors, type HomeActor } from '../lib/client/home_actors'
import { P2pProvider } from '../lib/client/p2p_react'
import { AccountProvider, useLiveSessions } from '../lib/client/react'
import { switcherSession } from '../lib/client/switch_actor'
import { createSwitcherSource } from '../lib/client/switcher_rows'
import { ownInstance } from '../lib/instances'
import { built } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { useAddingAllowed } from './add_instance'

export function ActorScope({ actor, children }: { actor: HomeActor; children: ReactNode }) {
  return (
    <AccountProvider session={actor.account}>
      <P2pProvider identity={actor.peer ?? actor.account.identities.viewed() ?? null}>
        {children}
      </P2pProvider>
    </AccountProvider>
  )
}

export function useHomeActors() {
  const [source] = useState(createSwitcherSource)
  const model = useSyncExternalStore(source.subscribe, source.getSnapshot, source.getSnapshot)
  const sessions = useLiveSessions()
  const allowed = useAddingAllowed()
  const origin = allowed ? undefined : ownInstance()?.origin
  const actors = useMemo(
    () => ({
      get: built(
        () => sessions.flatMap(s => [s.store.getState().settings.p2p, s.identities.list()]),
        () => homeActors(model.groups, origin, switcherSession)
      ),
      subscribe(changed: () => void) {
        const stops = sessions.flatMap(s => [
          s.store.subscribe((next, prev) => {
            if (next.settings.p2p !== prev.settings.p2p) changed()
          }),
          s.identities.subscribe(changed),
        ])
        return () => stops.forEach(stop => stop())
      },
    }),
    [sessions, origin, model]
  )
  return useLive(actors)
}
