import { time } from './platform/time'

type Report = Iterable<unknown>
type Reading = [string, Report]

export interface ReportSource {
  name: string
  connection: object
  read(): Promise<Report | null>
  current(): boolean
}

// getStats cannot be cancelled. Never start a second read on a stalled
// connection, and leave enough time before the next sample to update the UI.
export const REPORT_TIME_MS = 1200
export const REPORT_WORKERS = 8

export class CallReports {
  private pending = new WeakSet<object>()
  private stop: (() => void) | null = null

  cancel() {
    this.stop?.()
  }

  sample(sources: ReportSource[]): Promise<Reading[]> {
    this.cancel()
    if (!sources.length) return Promise.resolve([])
    return new Promise(resolve => {
      const readings = new Map<ReportSource, Report>()
      let next = 0
      const finish = () => {
        if (this.stop !== finish) return
        this.stop = null
        cancel()
        const result: Reading[] = []
        for (const source of sources) {
          const report = readings.get(source)
          if (report && source.current()) result.push([source.name, report])
        }
        // An unresolved browser promise must not retain the rest of the room.
        sources = []
        readings.clear()
        resolve(result)
      }
      this.stop = finish
      const cancel = time().after(REPORT_TIME_MS, finish)
      const worker = async () => {
        while (this.stop === finish && next < sources.length) {
          const source = sources[next++]
          if (this.pending.has(source.connection) || !source.current()) continue
          this.pending.add(source.connection)
          try {
            const report = await source.read()
            if (report && this.stop === finish) readings.set(source, report)
          } catch {
            // A single peer may have disconnected.
          } finally {
            this.pending.delete(source.connection)
          }
        }
      }
      const count = Math.min(sources.length, REPORT_WORKERS)
      void Promise.all(Array.from({ length: count }, worker)).then(finish, finish)
    })
  }
}
