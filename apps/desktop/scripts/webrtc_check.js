// Two peers in the page open a data channel over host candidates and exchange a message.
// WebKitGTK has no WebRTC of its own; on Linux the shell's plugin provides it.
const webRtcCheck = async () => {
  if (typeof window.RTCPeerConnection !== 'function') throw new Error('WebRTC is unavailable')
  if (!window.navigator.mediaDevices?.getUserMedia) throw new Error('Media capture is unavailable')
  const sleep = ms => new Promise(r => setTimeout(r, ms))
  const within = (what, promise) =>
    Promise.race([promise, sleep(20000).then(() => Promise.reject(new Error(what)))])
  const a = new window.RTCPeerConnection({ iceServers: [] })
  const b = new window.RTCPeerConnection({ iceServers: [] })
  try {
    // Each candidate goes to the other side as soon as it is found, the way signaling sends
    // them. One that gets there before the description it belongs to is refused.
    const refused = new Promise((_, reject) => {
      const relay = (from, to) => {
        from.onicecandidate = e => {
          if (e.candidate)
            to.addIceCandidate(e.candidate).catch(() =>
              reject(new Error('a candidate arrived before its description'))
            )
        }
      }
      relay(a, b)
      relay(b, a)
    })
    const sent = a.createDataChannel('smoke')
    const opened = new Promise(resolve => (sent.onopen = resolve))
    const heard = new Promise(resolve => {
      b.ondatachannel = e => (e.channel.onmessage = m => resolve(m.data))
    })
    await a.setLocalDescription(await a.createOffer())
    await b.setRemoteDescription(a.localDescription)
    await b.setLocalDescription(await b.createAnswer())
    await a.setRemoteDescription(b.localDescription)
    await within('the data channel did not open', Promise.race([opened, refused]))
    sent.send('ping')
    if ((await within('no message arrived', Promise.race([heard, refused]))) !== 'ping')
      throw new Error('the data channel changed the message')
  } finally {
    a.close()
    b.close()
  }
}

// Each peer sends the other video, one a camera and the other a screen, and shows what it
// receives in a muted <video> the way call tiles do. A picture that keeps changing must reach
// both. `displayMedia` starts the screen capture, which needs a user gesture.
const webRtcVideoCheck = async displayMedia => {
  const sleep = ms => new Promise(r => setTimeout(r, ms))
  const within = (what, promise, ms = 20000) =>
    Promise.race([promise, sleep(ms).then(() => Promise.reject(new Error(what)))])
  const camera = (
    await within(
      'the camera did not start',
      window.navigator.mediaDevices.getUserMedia({ video: { width: 640, height: 480 } })
    )
  ).getVideoTracks()[0]
  const screen = (
    await within('the screen capture did not start', displayMedia())
  ).getVideoTracks()[0]
  const a = new window.RTCPeerConnection({ iceServers: [] })
  const b = new window.RTCPeerConnection({ iceServers: [] })
  const tiles = []
  const tile = track => {
    const video = window.document.createElement('video')
    video.muted = true
    video.autoplay = true
    video.playsInline = true
    video.style.width = '320px'
    video.style.height = '180px'
    window.document.body.append(video)
    video.srcObject = new window.MediaStream([track])
    video.play().catch(() => {})
    tiles.push(video)
    return video
  }
  const decoded = async pc => {
    let frames = 0
    for (const stat of (await pc.getStats()).values())
      if (stat.type === 'inbound-rtp' && stat.kind === 'video') frames += stat.framesDecoded ?? 0
    return frames
  }
  // A frame of more than one colour, then frames still being decoded after it.
  const picture = async (video, pc, what) => {
    const canvas = window.document.createElement('canvas')
    canvas.width = 32
    canvas.height = 18
    const paint = canvas.getContext('2d', { willReadFrequently: true })
    let first = null
    for (const end = Date.now() + 40000; Date.now() < end; await sleep(250)) {
      if (!video.videoWidth || video.readyState < 2) continue
      paint.drawImage(video, 0, 0, canvas.width, canvas.height)
      const { data } = paint.getImageData(0, 0, canvas.width, canvas.height)
      const colours = new Set()
      for (let i = 0; i < data.length; i += 4)
        colours.add(((data[i] >> 4) << 8) | ((data[i + 1] >> 4) << 4) | (data[i + 2] >> 4))
      if (colours.size < 2) continue
      first ??= await decoded(pc)
      if ((await decoded(pc)) >= first + 5)
        return `${what} ${video.videoWidth}x${video.videoHeight}`
    }
    const frames = await decoded(pc)
    throw new Error(
      `no moving ${what} picture arrived (${frames} frames decoded, ${video.videoWidth}x${video.videoHeight} shown)`
    )
  }
  try {
    for (const [from, to] of [
      [a, b],
      [b, a],
    ])
      from.onicecandidate = e => e.candidate && to.addIceCandidate(e.candidate).catch(() => {})
    const arriving = (pc, what) =>
      within(
        `no ${what} track arrived`,
        new Promise(resolve => (pc.ontrack = e => resolve(tile(e.track))))
      )
    const atB = arriving(b, 'camera')
    const atA = arriving(a, 'screen')
    a.addTrack(camera)
    await within(
      'the video negotiation did not finish',
      (async () => {
        await a.setLocalDescription(await a.createOffer())
        await b.setRemoteDescription(a.localDescription)
        b.addTrack(screen)
        await b.setLocalDescription(await b.createAnswer())
        await a.setRemoteDescription(b.localDescription)
      })()
    )
    return await Promise.all([
      atB.then(video => picture(video, b, 'camera')),
      atA.then(video => picture(video, a, 'screen')),
    ])
  } finally {
    a.close()
    b.close()
    camera.stop()
    screen.stop()
    for (const video of tiles) video.remove()
  }
}
