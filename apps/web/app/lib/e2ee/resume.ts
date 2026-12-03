// What a device does when the app comes back after the system put it to sleep: it connects
// again, which announces what it supports and, once connected, reads every group's log and tops
// its KeyPackages up; a call it is in refreshes its own record at once.
export const RESUME_GAP_MS = 60_000

export interface ResumeDeps {
  // This tab runs the device's encryption.
  owned: () => boolean
  // The live connection still counts as up.
  connected: () => boolean
  reconnect: () => void
  call: () => { resume(): Promise<void> } | null
}

export const resumed = (d: ResumeDeps) => {
  if (!d.owned()) return
  if (d.connected()) d.reconnect()
  void d.call()?.resume()
}
