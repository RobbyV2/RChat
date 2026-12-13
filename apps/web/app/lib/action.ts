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
  // The line of the run before stays until this one answers: it goes when the work ends well and
  // gives way to the new line when it fails. Without it the line is cleared as the work starts.
  keep?: boolean
  // Wraps what says the error, taken when the work starts: a session's guard keeps an error of
  // work the session no longer owns unsaid.
  guard?: (say: (line: string) => void) => (line: string) => void
}

const messageOf = (e: unknown) => (e instanceof Error ? e.message : String(e))

// `set` hears each state; `live` is false once nobody shows it (the dialog closed, the session
// changed), and the state is left alone from then on. `run` answers what the work answered, or
// undefined for work that threw or never started. `fail` shows a line of the caller's own; said
// while work runs, it stays when the work ends.
export const actionRunner = (
  set: (state: ActionState) => void,
  live: () => boolean = () => true
) => {
  let running = false
  let error: string | null = null
  // Whether the run under way has said a line of its own.
  let said = false
  const hear = (line: string | null) => {
    said = true
    error = line
  }
  const run = async <T>(
    work: () => Promise<T> | T,
    opts: ActionOptions = {}
  ): Promise<T | undefined> => {
    if (running) return undefined
    running = true
    said = false
    if (!opts.keep) error = null
    set({ busy: true, error })
    const say = opts.guard ? opts.guard(hear) : hear
    try {
      const out = await work()
      if (!said) error = null
      return out
    } catch (e) {
      if (!opts.ignore?.(e)) say((opts.text ?? messageOf)(e))
      return undefined
    } finally {
      running = false
      if (live()) set({ busy: false, error })
    }
  }
  const fail = (line: string | null) => {
    hear(line)
    if (live()) set({ busy: running, error })
  }
  return { run, fail }
}
