export interface Budget {
  readonly calls: number
  readonly bytes: number
}

export type Exhausted = 'calls' | 'bytes'

export class PluginBudgetError extends Error {
  readonly kind: Exhausted
  constructor(kind: Exhausted) {
    super(`plugin ${kind} budget exceeded`)
    this.name = 'PluginBudgetError'
    this.kind = kind
  }
}

export class PluginMeter {
  readonly budget: Budget
  private calls = 0
  private bytes = 0
  constructor(budget: Budget) {
    if (
      !Number.isSafeInteger(budget.calls) ||
      budget.calls < 0 ||
      !Number.isSafeInteger(budget.bytes) ||
      budget.bytes < 0
    )
      throw new PluginBudgetError('calls')
    this.budget = Object.freeze({ calls: budget.calls, bytes: budget.bytes })
  }
  used(): Budget {
    return { calls: this.calls, bytes: this.bytes }
  }
  consume(bytes: number): void {
    if (!Number.isSafeInteger(bytes) || bytes < 0 || this.bytes + bytes > this.budget.bytes)
      throw new PluginBudgetError('bytes')
    if (this.calls >= this.budget.calls) throw new PluginBudgetError('calls')
    this.calls += 1
    this.bytes += bytes
  }
  reset(): void {
    this.calls = 0
    this.bytes = 0
  }
}
