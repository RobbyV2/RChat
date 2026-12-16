'use client'

import { useFx } from './fx_layer'
import { RetroButtonWall } from './retro_button_wall'

// The web buttons of a profile or contact card: its last section, while fun effects are on.
// Every fact is one the card already shows. Nothing is rendered when there is none.
export function ProfileWall({
  createdAt = null,
  joinedAt = null,
  friend = false,
  contact = false,
}: {
  createdAt?: number | null
  // In a server's context: when this member joined it.
  joinedAt?: number | null
  friend?: boolean
  contact?: boolean
}) {
  const fx = useFx()
  if (!fx || !fx.policy.get().instanceOn || !fx.profile.prefs().on) return null
  if (createdAt === null && joinedAt === null && !friend && !contact) return null
  const style = fx.tab.style.read()
  return (
    <RetroButtonWall
      kind="profile"
      profile={{
        createdAt,
        now: Math.floor(fx.tab.clock.now() / 1000),
        ...(joinedAt === null ? {} : { member: { joinedAt } }),
        friend,
        contact,
      }}
      vintage={style.style === 'vintage' || style.occasion !== null}
      moments={fx.profile.prefs().moments}
    />
  )
}

// The web buttons of a server, on its overview.
export function ServerWall({ createdAt, members }: { createdAt: number | null; members: number }) {
  const fx = useFx()
  if (!fx || createdAt === null || !fx.policy.get().instanceOn || !fx.profile.prefs().on)
    return null
  const style = fx.tab.style.read()
  return (
    <RetroButtonWall
      kind="server"
      server={{ createdAt, now: Math.floor(fx.tab.clock.now() / 1000), members }}
      vintage={style.style === 'vintage' || style.occasion !== null}
      moments={fx.profile.prefs().moments}
    />
  )
}
