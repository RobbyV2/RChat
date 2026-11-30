// Records the diagnostics of a deliberately failing operation so the test can assert them.
export const recordedWarnings = async (f: () => unknown) => {
  const warn = console.warn
  const said: unknown[][] = []
  console.warn = (...a: unknown[]) => void said.push(a)
  try {
    await f()
  } finally {
    console.warn = warn
  }
  return said
}
