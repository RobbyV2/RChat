// Process loopback (Windows 10 build 20348 and later): the audio engine mixes everything that
// plays except the given process tree, this app's, and converts it to the format asked for.
use super::{CHANNELS, Chunks, Offer, RATE, Sink};
use std::{
    mem::ManuallyDrop,
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread::JoinHandle,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_FAIL, HANDLE, WAIT_OBJECT_0},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
                AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
                ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
                IActivateAudioInterfaceCompletionHandler,
                IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
            },
            Multimedia::WAVE_FORMAT_IEEE_FLOAT,
        },
        System::{
            Com::{
                BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject,
                IAgileObject_Impl,
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
            },
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
            Variant::VT_BLOB,
        },
    },
    core::{HRESULT, IUnknown, Interface, PCWSTR, Ref, implement},
};

// The first build with process loopback capture.
const PROCESS_LOOPBACK_BUILD: u32 = 20_348;
// How long the capture waits for audio before it looks at whether it should stop.
const WAIT_MS: u32 = 100;
// How long the audio service may take to hand over the capture.
const ACTIVATE_MS: u32 = 5000;

pub(super) fn offer() -> Offer {
    Offer {
        apps: None,
        system: crate::streaming::windows_build().is_some_and(|b| b >= PROCESS_LOOPBACK_BUILD),
    }
}

struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self, String> {
        unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map(Event)
            .map_err(|e| format!("CreateEventW: {e}"))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Done {
    client: Mutex<Option<windows::core::Result<IAudioClient>>>,
    event: Event,
}

// The completion runs on a thread of the audio service's choosing; the client it hands over is
// used only after the event says it is there.
unsafe impl Send for Done {}
unsafe impl Sync for Done {}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Activated {
    done: Arc<Done>,
}

impl IAgileObject_Impl for Activated_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let client = (|| {
            let operation = operation.ok()?;
            let mut status = HRESULT(0);
            let mut found: Option<IUnknown> = None;
            unsafe { operation.GetActivateResult(&mut status, &mut found) }?;
            status.ok()?;
            found
                .ok_or_else(|| windows::core::Error::from(E_FAIL))?
                .cast::<IAudioClient>()
        })();
        *self.done.client.lock().unwrap_or_else(|e| e.into_inner()) = Some(client);
        unsafe {
            let _ = SetEvent(self.done.event.0);
        }
        Ok(())
    }
}

fn activate() -> Result<IAudioClient, String> {
    let done = Arc::new(Done {
        client: Mutex::new(None),
        event: Event::new()?,
    });
    let handler: IActivateAudioInterfaceCompletionHandler = Activated { done: done.clone() }.into();
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: std::process::id(),
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let blob = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
            }),
        },
    });
    let _operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const *blob),
            &handler,
        )
    }
    .map_err(|e| format!("ActivateAudioInterfaceAsync: {e}"))?;
    if unsafe { WaitForSingleObject(done.event.0, ACTIVATE_MS) } != WAIT_OBJECT_0 {
        return Err("Process loopback did not start".into());
    }
    done.client
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_else(|| Err(windows::core::Error::from(E_FAIL)))
        .map_err(|e| format!("Process loopback: {e}"))
}

fn run(
    stop: &AtomicBool,
    send: &mut dyn FnMut(&[u8]) -> bool,
    ready: &Sender<Result<(), String>>,
) -> Result<(), String> {
    let client = activate()?;
    let block = (CHANNELS * size_of::<f32>()) as u16;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None) }
        .map_err(|e| format!("Initialize: {e}"))?;
    let event = Event::new()?;
    unsafe { client.SetEventHandle(event.0) }.map_err(|e| format!("SetEventHandle: {e}"))?;
    let capture: IAudioCaptureClient =
        unsafe { client.GetService() }.map_err(|e| format!("GetService: {e}"))?;
    unsafe { client.Start() }.map_err(|e| format!("Start: {e}"))?;
    let _ = ready.send(Ok(()));
    let silent = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
    let mut chunks = Chunks::default();
    let mut open = true;
    while open && !stop.load(Ordering::Relaxed) {
        unsafe {
            WaitForSingleObject(event.0, WAIT_MS);
        }
        while open {
            let waiting = unsafe { capture.GetNextPacketSize() }
                .map_err(|e| format!("GetNextPacketSize: {e}"))?;
            if waiting == 0 {
                break;
            }
            let (mut data, mut frames, mut state) = (null_mut(), 0u32, 0u32);
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut state, None, None) }
                .map_err(|e| format!("GetBuffer: {e}"))?;
            let samples = frames as usize * CHANNELS;
            open = if state & silent != 0 || data.is_null() {
                chunks.silence(samples, send)
            } else {
                let read = unsafe { std::slice::from_raw_parts(data.cast::<f32>(), samples) };
                chunks.push(read, send)
            };
            unsafe { capture.ReleaseBuffer(frames) }.map_err(|e| format!("ReleaseBuffer: {e}"))?;
        }
    }
    unsafe {
        let _ = client.Stop();
    }
    Ok(())
}

pub(super) struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn start(mut send: Sink) -> Result<Capture, String> {
    if !offer().system {
        return Err("Share audio needs Windows build 20348 or later".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let (ready, started) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("rchat-share-audio".into())
        .spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            if let Err(error) = run(&flag, &mut *send, &ready) {
                let _ = ready.send(Err(error));
            }
            if com {
                unsafe { CoUninitialize() };
            }
        })
        .map_err(|e| e.to_string())?;
    let capture = Capture {
        stop,
        thread: Some(thread),
    };
    match started.recv() {
        Ok(Ok(())) => Ok(capture),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("Share audio stopped before it started".into()),
    }
}
