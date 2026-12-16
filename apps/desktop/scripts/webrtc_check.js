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
