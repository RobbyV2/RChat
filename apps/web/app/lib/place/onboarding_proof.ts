import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { solver } from '../platform/puzzle_solver'
import { hostOf } from '../qualified'
import { confirmSlow, deviceQueue } from '../trust/checks'
import { RATES, estimateMs, needsConfirm, words } from '../trust/estimate'

export const solveTime = (work: number) => words(estimateMs(work, RATES.phone, 1))

// Never cache or share this solve with the API token queue. It buys admission to one server.
export async function proveMembership(
  account: AccountSession,
  name: string,
  signal: AbortSignal,
  progress: (fraction: number) => void
) {
  const path = { name }
  const first = await sendTo(account, ask.call(ops.prove_device, { path, body: {}, signal }))
  const work = first.missing.find(item => item.kind === 'pow')?.work
  if (signal.aborted || typeof work !== 'number') return
  const origin = account.conn.origin
  const handle = deviceQueue().add('foreground', async turn => {
    const challenge = await sendTo(
      account,
      ask.trustChallenge({ class: 'general', algs: ['s256'], min_work: work }, {}, turn.signal)
    )
    const device = solver()
    const oneCore = turn.threads() === 'one'
    const duration = estimateMs(
      challenge.work,
      device.rate() ?? RATES.phone,
      oneCore ? 1 : device.threads()
    )
    if (needsConfirm(duration) && !(await confirmSlow(duration, hostOf(origin) ?? origin))) return
    const answer = await device.solve(origin, challenge, {
      signal: turn.signal,
      turn: turn.next,
      oneCore,
      onProgress: p => progress(Math.min(1, p.tries / Math.max(1, challenge.work))),
    })
    if (turn.signal.aborted) return
    await sendTo(
      account,
      ask.call(ops.prove_device, {
        path,
        body: { challenge: challenge.challenge, nonces: answer.nonces },
        signal: turn.signal,
      })
    )
  })
  signal.addEventListener('abort', handle.cancel, { once: true })
  try {
    await handle.done
  } finally {
    signal.removeEventListener('abort', handle.cancel)
  }
}
