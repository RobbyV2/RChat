'use client'

import { Fragment, useMemo, type ReactNode } from 'react'
import { dayStarts } from '../lib/date_dividers'
import { DateDivider } from './date_divider'

export interface ChannelReply {
  key: string | number
  ts: number
  body: ReactNode
}

export type ReplyGaps = ReadonlyMap<number, readonly ChannelReply[]>

// Date headings and the outbox follow what is actually visible, including private
// replies between folded messages. Only public indices reach the message renderer.
export function TimelineRows<M>({
  messages,
  at,
  keyOf,
  replies,
  shown,
  dayAbove = null,
  row,
  tail,
}: {
  messages: readonly M[]
  at: (message: M) => number
  keyOf: (message: M) => string | number
  replies?: ReplyGaps
  shown?: readonly boolean[]
  dayAbove?: number | null
  row: (message: M, index: number) => ReactNode
  tail?: (lastShownAt: number | null) => ReactNode
}) {
  const { order, times, days } = useMemo(() => {
    const order: (number | ChannelReply)[] = []
    const times: number[] = []
    for (let i = 0; i <= messages.length; i++) {
      const group = replies?.get(i)
      if (group)
        for (const reply of group) {
          order.push(reply)
          times.push(reply.ts)
        }
      if (i < messages.length && shown?.[i] !== false) {
        order.push(i)
        times.push(at(messages[i]))
      }
    }
    return { order, times, days: dayStarts(times, dayAbove) }
  }, [messages, at, replies, shown, dayAbove])
  return (
    <>
      {order.map((item, i) => (
        <Fragment key={typeof item === 'number' ? keyOf(messages[item]) : `private:${item.key}`}>
          {days.has(i) && <DateDivider at={times[i]} />}
          {typeof item === 'number' ? row(messages[item], item) : item.body}
        </Fragment>
      ))}
      {tail?.(times.at(-1) ?? dayAbove)}
    </>
  )
}
