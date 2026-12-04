import { describe, expect, test } from 'bun:test'
import type { Invoke, InvokeArgs } from '../platform/desktop'
import { desktopStreaming } from '../platform/streaming'

const shell = (hold: () => Promise<number>) => {
  const calls: [string, InvokeArgs | undefined][] = []
  const invoke = (async (cmd: string, args?: InvokeArgs) => {
    calls.push([cmd, args])
    return cmd === 'streaming_hold' ? hold() : undefined
  }) as Invoke
  return { calls, streaming: desktopStreaming(invoke) }
}

const settle = () => new Promise(resolve => setTimeout(resolve, 0))

describe('the desktop app works for a share', () => {
  test('a hold names whether a whole screen is shared, and its end releases it once', async () => {
    const { calls, streaming } = shell(async () => 7)
    const end = streaming.hold(true)
    end()
    end()
    await settle()
    expect(calls).toEqual([
      ['streaming_hold', { screen: true }],
      ['streaming_release', { id: 7 }],
    ])
  })

  test('a hold the app refused releases nothing', async () => {
    const { calls, streaming } = shell(() => Promise.reject(new Error('no')))
    streaming.hold(false)()
    await settle()
    expect(calls).toEqual([['streaming_hold', { screen: false }]])
  })
})
