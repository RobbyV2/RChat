import { createStore } from 'zustand/vanilla'

interface CameraPrompt {
  track: MediaStreamTrack
  switching: boolean
  finish: (useCamera: boolean) => void
}

// The camera capture stays local while its owner decides whether to share it in this call.
export class CameraPreview {
  readonly prompt = createStore<CameraPrompt | null>(() => null)
  private approved = false

  reset() {
    this.prompt.getState()?.finish(false)
    this.approved = false
  }

  async confirm(track: MediaStreamTrack, signal: AbortSignal, switching = false): Promise<boolean> {
    if (signal.aborted || track.readyState === 'ended') return false
    if (this.approved && !switching) return true
    return new Promise(resolve => {
      const cancel = () => prompt.finish(false)
      const prompt: CameraPrompt = {
        track,
        switching,
        finish: useCamera => {
          if (this.prompt.getState() !== prompt) return
          track.removeEventListener('ended', cancel)
          signal.removeEventListener('abort', cancel)
          this.approved = useCamera && !signal.aborted && track.readyState !== 'ended'
          this.prompt.setState(null, true)
          resolve(this.approved)
        },
      }
      track.addEventListener('ended', cancel)
      signal.addEventListener('abort', cancel)
      this.prompt.setState(prompt, true)
    })
  }
}
