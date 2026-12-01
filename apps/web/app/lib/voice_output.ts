// A call shares one audio context for adjusted streams. Unity playback uses the
// original track, including on platforms where the browser controls its output.
export class VoiceOutput {
  private context: AudioContext | null = null

  adjust(track: MediaStreamTrack, initial: number) {
    const context = (this.context ??= new AudioContext())
    const source = context.createMediaStreamSource(new MediaStream([track]))
    const gain = context.createGain()
    const output = context.createMediaStreamDestination()
    gain.gain.value = initial / 100
    source.connect(gain)
    gain.connect(output)
    return {
      stream: output.stream,
      level: (percent: number) => {
        gain.gain.setTargetAtTime(percent / 100, context.currentTime, 0.01)
      },
      close: () => {
        source.disconnect()
        gain.disconnect()
        for (const generated of output.stream.getTracks()) generated.stop()
      },
    }
  }

  get suspended() {
    return this.context !== null && this.context.state !== 'running'
  }

  async resume() {
    if (this.suspended) await this.context?.resume()
  }

  close() {
    const context = this.context
    this.context = null
    if (context && context.state !== 'closed') void context.close()
  }
}
