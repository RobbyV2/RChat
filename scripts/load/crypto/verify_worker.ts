// A signature checker for the bench's pool: what the app's worker does for `{verify}` (p2p.worker.ts).
import { ready } from '../../../apps/web/app/lib/crypto/load'
import { runSigJob, type SigJob } from '../../../apps/web/app/lib/p2p/keys'
import { cryptoWasm } from '../../../apps/web/app/lib/__tests__/helpers/crypto'

const loading = ready(cryptoWasm)
self.onmessage = (e: MessageEvent<{ verify: { id: number; jobs: SigJob[] } }>) => {
  const { id, jobs } = e.data.verify
  void loading.then(() => postMessage({ verified: { id, ok: jobs.map(runSigJob) } }))
}
