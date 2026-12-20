//! The native end of scripts/p2p_native_rtc.ts. Only session descriptions cross stdio.
use rchat_p2p_native::{
    core::{host::Channel, proto::limits},
    rtc::{DataPipe, PipeEvent},
};
use std::{env, error::Error, io, time::Duration};

const WAIT: Duration = Duration::from_secs(15);

fn remote_sdp() -> Result<String, Box<dyn Error>> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let addr = args.next().ok_or("expected local address")?.parse()?;
    let channel = match args.next().as_deref() {
        Some("rcp1") => Channel::Session,
        Some("rcp1b") => Channel::Bulk,
        _ => return Err("expected channel label".into()),
    };
    let mut pipe = DataPipe::bind(addr, channel, &limits::registry().local([])).await?;
    match args.next().as_deref() {
        Some("offer") => {
            println!("{}", serde_json::to_string(&pipe.offer()?)?);
            let remote = remote_sdp()?;
            pipe.accept(&remote)?;
            pipe.resolve_hosts(&remote).await?;
        }
        Some("answer") => {
            let remote = remote_sdp()?;
            let answer = pipe.answer(&remote)?;
            println!("{}", serde_json::to_string(&answer)?);
            pipe.resolve_hosts(&remote).await?;
        }
        _ => return Err("expected offer or answer".into()),
    }
    pipe.wait_open(WAIT).await?;
    let mut target = vec![0; 16_384];
    for (i, b) in target.iter_mut().enumerate() {
        *b = i as u8;
    }
    if tokio::time::timeout(WAIT, pipe.recv()).await?? != PipeEvent::Data(target.clone()) {
        return Err("browser frame mismatch".into());
    }
    target.reverse();
    if !pipe.send(&target)? {
        return Err("buffer full".into());
    }
    if tokio::time::timeout(WAIT, pipe.recv()).await?? != PipeEvent::Data(vec![7]) {
        return Err("browser acknowledgement missing".into());
    }
    Ok(())
}
