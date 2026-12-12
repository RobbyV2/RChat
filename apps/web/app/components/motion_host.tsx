'use client'

import { useLayoutEffect } from 'react'
import { useStore } from '../lib/client/react'
import { applyMotion, stopMotion } from '../lib/motion/host'
import { useMotionDevice } from '../lib/motion/use_motion'

// Runs the shown account's Animations setting on this tab.
export function MotionHost() {
  const anim = useStore(s => s.anim)
  const { reduced, power } = useMotionDevice(anim.motion, anim.on)
  useLayoutEffect(() => {
    void applyMotion(anim, { reduced, power })
  }, [anim, reduced, power])
  useLayoutEffect(() => stopMotion, [])
  return null
}
