//! Use system audio clients only at runtime. Their pipes isolate blocking
//! device I/O from the terminal and network. No shell or inherited secrets.
use super::{Frame, Receiver, SAMPLES, SyncSender};
use std::{
    env,
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
};

fn command(tool: &str) -> Option<Command> {
    let path = ["/usr/bin", "/bin"]
        .into_iter()
        .map(|base| Path::new(base).join(tool))
        .find(|p| p.is_file())?;
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "HOME",
        "XDG_RUNTIME_DIR",
        "PULSE_SERVER",
        "PULSE_RUNTIME_PATH",
        "PULSE_COOKIE",
        "ALSA_CONFIG_PATH",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Some(cmd)
}

fn tool(input: bool) -> &'static str {
    if input { "arecord" } else { "aplay" }
}

fn names(tool: &str, args: &[&str], pulse: bool) -> Vec<String> {
    let Some(output) =
        command(tool).and_then(|mut c| c.args(args).stdout(Stdio::piped()).output().ok())
    else {
        return vec![];
    };
    if !output.status.success() {
        return vec![];
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            if pulse {
                line.split_whitespace().nth(1)
            } else {
                (!line.starts_with(char::is_whitespace)).then_some(line)
            }
        })
        .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .take(512)
        .map(|s| format!("{}:{s}", if pulse { "pulse" } else { "alsa" }))
        .collect()
}

pub(super) fn list(input: bool) -> Vec<String> {
    let mut names_out = vec![];
    if command("pacat").is_some() {
        let kind = if input { "sources" } else { "sinks" };
        names_out.extend(names("pactl", &["list", "short", kind], true));
    }
    names_out.extend(names(tool(input), &["-L"], false));
    names_out
}

pub(super) struct Stream(Child);

impl Stream {
    pub fn healthy(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn open(input: bool, selected: Option<&str>) -> Option<Stream> {
    let alsa = || {
        let mut cmd = command(tool(input))?;
        cmd.args([
            "-q",
            "-t",
            "raw",
            "-f",
            "S16_LE",
            "-r",
            "48000",
            "-c",
            "1",
            "--period-time=20000",
            "--buffer-time=80000",
        ]);
        if let Some(s) = selected {
            cmd.arg("-D").arg(s.strip_prefix("alsa:")?);
        }
        Some(cmd)
    };
    let pulse = || {
        let mut cmd = command("pacat")?;
        cmd.arg(if input { "--record" } else { "--playback" })
            .args([
                "--raw",
                "--format=s16le",
                "--rate=48000",
                "--channels=1",
                "--latency-msec=40",
                "--process-time-msec=20",
                "--client-name=RChat",
            ]);
        if let Some(s) = selected {
            cmd.arg(format!("--device={}", s.strip_prefix("pulse:")?));
        }
        Some(cmd)
    };
    let mut cmd = if selected.is_some_and(|s| s.starts_with("alsa:")) {
        alsa()?
    } else if selected.is_some() {
        pulse()?
    } else {
        alsa()?
    };
    if input {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdin(Stdio::piped());
    }
    cmd.spawn().ok().map(Stream)
}

pub(super) fn input(selected: Option<&str>, tx: SyncSender<Frame>) -> Option<Stream> {
    let mut stream = open(true, selected)?;
    let mut pipe = stream.0.stdout.take()?;
    thread::Builder::new()
        .spawn(move || {
            let mut raw = [0; SAMPLES * 2];
            while pipe.read_exact(&mut raw).is_ok() {
                let frame = std::array::from_fn(|i| {
                    f32::from(i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]])) / 32768.0
                });
                if tx.send(Box::new(frame)).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(stream)
}

pub(super) fn output(selected: Option<&str>, rx: Receiver<Frame>) -> Option<Stream> {
    let mut stream = open(false, selected)?;
    let mut pipe = stream.0.stdin.take()?;
    thread::Builder::new()
        .spawn(move || {
            let mut raw = [0; SAMPLES * 2];
            while let Ok(frame) = rx.recv() {
                for (bytes, sample) in raw.as_chunks_mut::<2>().0.iter_mut().zip(frame.iter()) {
                    bytes.copy_from_slice(&((*sample * 32768.0) as i16).to_le_bytes());
                }
                if pipe.write_all(&raw).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(stream)
}
