'use client'

import { Check, CircleAlert } from 'lucide-react'
import { useEffect } from 'react'
import { useStore } from 'zustand'
import type { ActionToast } from '../lib/client/action_toasts'
import { client } from '../lib/client/client'
import { plays } from '../lib/motion/play'
import { time } from '../lib/platform/time'
import { Button } from './controls'
import { Stack } from './layout'

function Toast({ item }: { item: ActionToast }) {
  const failed = item.kind === 'fail'
  useEffect(() => time().after(4000, () => client.toasts.dismiss(item.id)), [item.id])
  return (
    <div ref={plays('toast')} role={failed ? 'alert' : 'status'} aria-atomic="true">
      <Button
        variant={failed ? 'filled-danger' : 'inverse'}
        icon={failed ? CircleAlert : Check}
        raised
        title="Dismiss"
        onClick={() => client.toasts.dismiss(item.id)}
      >
        {item.text}
      </Button>
    </div>
  )
}

export function ActionToasts() {
  const items = useStore(client.toasts.store)
  if (!items.length) return null
  return (
    <Stack gap="xs" align="center" look="action-toasts">
      {items.map(item => (
        <Toast key={item.id} item={item} />
      ))}
    </Stack>
  )
}
