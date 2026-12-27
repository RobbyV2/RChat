'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { refusalOf } from '../../lib/api_errors'
import type { AppRecord, InstalledApp } from '../../lib/apps/installed'
import type { RecordToolClient } from '../../lib/apps/record_tools'
import { useAction, useRefreshOn, useSource } from '../loaded'

export interface ToolContext {
  app: InstalledApp
  record: AppRecord
  tools: RecordToolClient
  withdraw: () => void
}

function unavailable(error: unknown) {
  const why = refusalOf(error)
  return (
    why.status === 404 ||
    why.kind === 'sign_in' ||
    why.kind === 'denied' ||
    (why.status === null && why.kind === 'unknown' && why.message === 'Not found')
  )
}

// Each disclosure owns its in-flight work. A revoked read must never become a
// refresh error beside the previous answer, as a transient connection issue can.
export function useRecordTool<T>(
  { tools, withdraw }: ToolContext,
  read: (signal: AbortSignal) => Promise<T>,
  deps: readonly unknown[] = []
) {
  const [load, source] = useSource(
    async signal => {
      try {
        return await read(signal)
      } catch (error) {
        if (
          !signal.aborted &&
          !tools.session.aborted &&
          (unavailable(error) || refusalOf(error).status === 403)
        )
          withdraw()
        throw error
      }
    },
    [tools, ...deps],
    { everyMs: 30000 }
  )
  useRefreshOn(source, { front: true })
  const action = useAction()
  const [error, setError] = useState<unknown>()
  const pending = useRef<AbortController | null>(null)
  useLayoutEffect(() => () => pending.current?.abort(), [])

  const change = (send: (signal: AbortSignal) => Promise<void>, done?: () => void) =>
    void action.run(async () => {
      const operation = new AbortController()
      pending.current = operation
      const current = () => !operation.signal.aborted && !tools.session.aborted
      setError(undefined)
      try {
        await send(operation.signal)
        if (!current()) return
        done?.()
        source.retry()
      } catch (error) {
        if (!current()) return
        if (unavailable(error)) {
          withdraw()
          return
        }
        setError(error)
        if (refusalOf(error).kind === 'conflict') source.refresh()
      }
    })
  return {
    load,
    busy: action.busy,
    change,
    error,
    clear: () => setError(undefined),
    refresh: source.refresh,
  }
}
