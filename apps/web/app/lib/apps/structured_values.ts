import type { Cancel, Scheduler } from '../clock'
import { checkedValues } from './office_sheet'
import { isSheet, type LiveValue, type Sheet } from './structured'

export type Calculation =
  { status: 'pending' } | { status: 'ready'; values: string[][] } | { status: 'failed' } | null

export type Calculate = (signal: AbortSignal) => Promise<{ version: number; values: string[][] }>

// Computing a saved workbook can take longer than a document poll. Keep its
// cancellation and timer separate so it never delays an edit or access check.
export function sheetCalculations(
  time: Pick<Scheduler, 'after'>,
  calculate: Calculate | undefined,
  publish: (result: Calculation) => void,
  denied: (error: unknown) => boolean
) {
  let pending: AbortController | undefined
  let cancel: Cancel | undefined
  let current: { value: Sheet; version: number } | undefined

  function clear() {
    if (!current) return
    pending?.abort()
    cancel?.()
    current = pending = cancel = undefined
    publish(null)
  }

  function refresh(value: LiveValue, version: number, manual = false) {
    if (!calculate || !isSheet(value)) return
    if (!manual && current?.version === version && current.value === value) return
    clear()
    if (!manual && !value.tabs.some(tab => tab.cells.some(cell => cell.input.startsWith('='))))
      return
    current = { value, version }
    pending = new AbortController()
    const { signal } = pending
    const run = async () => {
      if (signal.aborted) return
      try {
        const result = await calculate(signal)
        if (!signal.aborted)
          publish({ status: 'ready', values: checkedValues(value, version, result) })
      } catch (error) {
        if (!signal.aborted && !denied(error)) publish({ status: 'failed' })
      }
    }
    publish({ status: 'pending' })
    if (manual) void run()
    else cancel = time.after(1500, () => void run())
  }

  return { clear, refresh }
}
