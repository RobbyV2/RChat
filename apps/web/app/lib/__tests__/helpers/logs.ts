// Records the diagnostics of a deliberately failing operation so the test can assert them.
export const recordedDiagnostics = async (level: 'warn' | 'error', f: () => unknown) => {
  const previous = console[level]
  const said: unknown[][] = []
  console[level] = (...a: unknown[]) => void said.push(a)
  try {
    await f()
  } finally {
    console[level] = previous
  }
  return said
}

export const recordedWarnings = (f: () => unknown) => recordedDiagnostics('warn', f)
