'use client'

import { useLayoutEffect } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { applyMotion, stopMotion } from '../lib/motion/host'
import { useMotionDevice } from '../lib/motion/use_motion'

// Runs the shown account's Animations setting on this tab.
export function MotionHost() {
  const account = useAccount()
  const owner = useStore(s => s.me?.username)
  const streamer = useStore(s => s.streamer)
  const anim = useStore(s => s.anim)
  const { reduced, power } = useMotionDevice(anim.motion, anim.on)
  // Discard any outgoing layer before another account or privacy mode paints.
  useLayoutEffect(() => stopMotion, [account, owner, streamer])
  useLayoutEffect(() => {
    void applyMotion(anim, { reduced, power })
  }, [anim, reduced, power, account, owner, streamer])
  return null
}
