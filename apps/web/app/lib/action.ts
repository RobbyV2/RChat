// One piece of work a control starts: while it runs the control is busy, and what it throws
// becomes the line shown under it. A second start while one runs does nothing.

export interface ActionState {
  busy: boolean
  error: string | null
}

export const IDLE_ACTION: ActionState = { busy: false, error: null }

export interface ActionOptions {
  // An error that is not shown (the person cancelled).
  ignore?: (e: unknown) => boolean
  // The line for an error, where its own message is not the one to show.
  text?: (e: unknown) => string
}

const messageOf = (e: unknown) => (e instanceof Error ? e.message : String(e))

// `set` hears each state; `live` is false once nobody shows it (the dialog closed, the session
// changed), and the state is left alone from then on. The run answers what the work answered,
// or undefined for work that threw or never started.
export const actionRunner = (set: (state: ActionState) => void, live: () => boolean = () => true) => {
  let running = false
  return async <T>(work: () => Promise<T> | T, opts: ActionOptions = {}): Promise<T | undefined> => {
    if (running) return undefined
    running = true
    set({ busy: true, error: null })
    let error: string | null = null
    try {
      return await work()
    } catch (e) {
      if (!opts.ignore?.(e)) error = (opts.text ?? messageOf)(e)
      return undefined
    } finally {
      running = false
      if (live()) set({ busy: false, error })
    }
  }
}
