//! Real-time external process audio loopback tap for feeding live visualizer FFT/oscilloscope
//! data without re-playing audio to speakers.
//!
//! On Windows, prefers Windows 10 2004+ / Windows 11 WASAPI Process Loopback
//! (`ActivateAudioInterfaceAsync` with `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` and
//! `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`) so only the target player's process tree
//! is captured with zero cross-talk from other applications. Automatically falls back to default
//! render-device WASAPI loopback (`AUDCLNT_STREAMFLAGS_LOOPBACK`) if process loopback is
//! unavailable or fails to initialize.
//!
//! On non-Windows platforms, compiles to a zero-overhead no-op stub.

use std::sync::Mutex;

use crate::external_pcm::SharedAudioBus;

/// Captures live PCM from an external process (such as Spotify Soloist) into a [`SharedAudioBus`]
/// visualizer without producing audio output.
///
/// Consumes 0% CPU when inactive (`target_pid == None`) and cleanly stops and joins its worker
/// thread on `set_target_pid(None)` or [`Drop`].
pub struct ExternalVisTap {
    bus: SharedAudioBus,
    state: Mutex<imp::TapState>,
}

impl ExternalVisTap {
    pub fn new(bus: SharedAudioBus) -> Self {
        Self {
            bus,
            state: Mutex::new(imp::TapState::new()),
        }
    }

    /// Starts or updates loopback capture for `pid`, or stops capture immediately when `None`
    /// (or `Some(0)`). Idempotent when called repeatedly with the same active PID.
    pub fn set_target_pid(&self, pid: Option<u32>) {
        let normalized = pid.filter(|&p| p != 0);
        if let Ok(mut guard) = self.state.lock() {
            guard.set_target_pid(normalized, &self.bus);
        }
    }

    /// Returns the currently targeted external process ID, if active.
    pub fn target_pid(&self) -> Option<u32> {
        self.state.lock().ok().and_then(|g| g.target_pid())
    }

    /// Returns `true` if a live capture worker is currently running.
    pub fn is_active(&self) -> bool {
        self.state.lock().map(|g| g.is_active()).unwrap_or(false)
    }

    /// Sets the external player's current linear volume (`0.0..=1.0`, default `1.0`) so
    /// loopback visualization compensates for output attenuation and preserves pre-volume
    /// Winamp levels.
    pub fn set_external_vis_volume(&self, volume: f32) {
        self.bus.set_external_vis_volume(volume);
    }

    /// Returns the currently configured external loopback volume reference (`0.0..=1.0`).
    pub fn external_vis_volume(&self) -> f32 {
        self.bus.external_vis_volume()
    }

    /// Stops any active loopback capture immediately and clears live visualizer state.
    pub fn stop(&self) {
        self.set_target_pid(None);
    }
}

impl Drop for ExternalVisTap {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Supported WASAPI / PCM wire sample encodings converted to normalized `f32` samples.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleEncoding {
    Float32,
    Int16,
    Int24,
    Int32,
}

/// Converts raw little-endian interleaved PCM bytes into normalized `f32` samples in `out`.
/// Returns `true` if any sample exceeded a tiny silence floor (`1e-6`), or `false` if silent.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_pcm_bytes(bytes: &[u8], encoding: SampleEncoding, out: &mut Vec<f32>) -> bool {
    out.clear();
    let mut has_signal = false;

    match encoding {
        SampleEncoding::Float32 => {
            out.reserve(bytes.len() / 4);
            for chunk in bytes.chunks_exact(4) {
                let raw = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let sample = if raw.is_finite() { raw } else { 0.0 };
                if sample.abs() > 1e-6 {
                    has_signal = true;
                }
                out.push(sample);
            }
        }
        SampleEncoding::Int16 => {
            out.reserve(bytes.len() / 2);
            const SCALE: f32 = 1.0 / 32768.0;
            for chunk in bytes.chunks_exact(2) {
                let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 * SCALE;
                if sample.abs() > 1e-6 {
                    has_signal = true;
                }
                out.push(sample);
            }
        }
        SampleEncoding::Int24 => {
            out.reserve(bytes.len() / 3);
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for chunk in bytes.chunks_exact(3) {
                // Sign-extend 24-bit little-endian signed integer into i32.
                let shifted = i32::from_le_bytes([0, chunk[0], chunk[1], chunk[2]]) >> 8;
                let sample = shifted as f32 * SCALE;
                if sample.abs() > 1e-6 {
                    has_signal = true;
                }
                out.push(sample);
            }
        }
        SampleEncoding::Int32 => {
            out.reserve(bytes.len() / 4);
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for chunk in bytes.chunks_exact(4) {
                let sample =
                    i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f32 * SCALE;
                if sample.abs() > 1e-6 {
                    has_signal = true;
                }
                out.push(sample);
            }
        }
    }

    has_signal
}

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::mem::{size_of, ManuallyDrop};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Media::Audio::{
        eConsole, eMultimedia, eRender, ActivateAudioInterfaceAsync,
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
        WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject,
        IAgileObject_Impl, BLOB, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentThread, SetEvent, SetThreadPriority, WaitForMultipleObjects,
        WaitForSingleObject, THREAD_PRIORITY_BELOW_NORMAL,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows_core::{implement, IUnknown, Interface, Ref, HRESULT, PCWSTR};

    use super::{decode_pcm_bytes, SampleEncoding};
    use crate::external_pcm::SharedAudioBus;

    /// Owned Win32 event handle that closes cleanly on [`Drop`] and can be shared across threads.
    struct EventHandle(isize);

    // SAFETY: Win32 event kernel handles are thread-safe OS objects valid process-wide until closed.
    unsafe impl Send for EventHandle {}
    unsafe impl Sync for EventHandle {}

    impl EventHandle {
        fn create(manual_reset: bool) -> Result<Self, String> {
            let h = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) }
                .map_err(|e| format!("CreateEventW failed: {e}"))?;
            Ok(Self(h.0 as isize))
        }

        #[inline]
        fn as_handle(&self) -> HANDLE {
            HANDLE(self.0 as *mut c_void)
        }

        #[inline]
        fn signal(&self) {
            unsafe {
                let _ = SetEvent(self.as_handle());
            }
        }
    }

    impl Drop for EventHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = CloseHandle(self.as_handle());
                }
                self.0 = 0;
            }
        }
    }

    struct StopSignal {
        stopped: AtomicBool,
        event: EventHandle,
    }

    impl StopSignal {
        fn new() -> Result<Self, String> {
            Ok(Self {
                stopped: AtomicBool::new(false),
                event: EventHandle::create(true)?,
            })
        }

        #[inline]
        fn signal(&self) {
            self.stopped.store(true, Ordering::Release);
            self.event.signal();
        }

        #[inline]
        fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        #[inline]
        fn event_handle(&self) -> HANDLE {
            self.event.as_handle()
        }

        fn sleep_interruptible_ms(&self, ms: u32) {
            if !self.is_stopped() {
                unsafe {
                    let _ = WaitForSingleObject(self.event_handle(), ms);
                }
            }
        }
    }

    struct RunningTap {
        pid: u32,
        stop: Arc<StopSignal>,
        join: Option<JoinHandle<()>>,
    }

    impl RunningTap {
        fn stop_and_join(&mut self) {
            self.stop.signal();
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }

    pub(super) struct TapState {
        running: Option<RunningTap>,
    }

    impl TapState {
        pub(super) fn new() -> Self {
            Self { running: None }
        }

        pub(super) fn target_pid(&self) -> Option<u32> {
            self.running.as_ref().map(|r| r.pid)
        }

        pub(super) fn is_active(&self) -> bool {
            self.running
                .as_ref()
                .and_then(|r| r.join.as_ref())
                .map(|j| !j.is_finished())
                .unwrap_or(false)
        }

        pub(super) fn set_target_pid(&mut self, pid: Option<u32>, bus: &SharedAudioBus) {
            if pid.is_none() && self.running.is_none() {
                return;
            }
            if let Some(ref current) = self.running {
                if Some(current.pid) == pid
                    && current
                        .join
                        .as_ref()
                        .map(|j| !j.is_finished())
                        .unwrap_or(false)
                {
                    return;
                }
            }

            let had_running = if let Some(mut old) = self.running.take() {
                old.stop_and_join();
                true
            } else {
                false
            };

            let Some(target_pid) = pid else {
                if had_running {
                    bus.clear_vis();
                }
                return;
            };

            let Ok(stop_sig) = StopSignal::new() else {
                bus.clear_vis();
                return;
            };
            let stop = Arc::new(stop_sig);
            let stop_worker = Arc::clone(&stop);
            let bus_worker = bus.clone();

            let spawn_res = thread::Builder::new()
                .name("astoria-vis-loopback".to_string())
                .stack_size(512 * 1024)
                .spawn(move || {
                    run_loopback_worker(target_pid, bus_worker, stop_worker);
                });

            match spawn_res {
                Ok(join) => {
                    self.running = Some(RunningTap {
                        pid: target_pid,
                        stop,
                        join: Some(join),
                    });
                }
                Err(_) => {
                    bus.clear_vis();
                }
            }
        }
    }

    struct ComGuard(bool);

    impl ComGuard {
        fn init_mta() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_ok() {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(format!("CoInitializeEx failed: {hr:?}"))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct CoTaskMemGuard(*const c_void);

    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CoTaskMemFree(Some(self.0));
                }
                self.0 = ptr::null();
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct CaptureFormat {
        sample_rate: u32,
        channels: u16,
        bytes_per_frame: usize,
        encoding: SampleEncoding,
    }

    struct ActiveLoopback {
        audio_client: IAudioClient,
        capture_client: IAudioCaptureClient,
        format: CaptureFormat,
        sample_ready_event: Option<EventHandle>,
    }

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationCompletionHandler {
        event: Arc<EventHandle>,
    }

    impl IAgileObject_Impl for ActivationCompletionHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationCompletionHandler_Impl {
        fn ActivateCompleted(
            &self,
            _activateoperation: Ref<IActivateAudioInterfaceAsyncOperation>,
        ) -> windows_core::Result<()> {
            self.event.signal();
            Ok(())
        }
    }

    fn make_waveformat(sample_rate: u32, channels: u16, encoding: SampleEncoding) -> WAVEFORMATEX {
        let (tag, bits_per_sample): (u16, u16) = match encoding {
            SampleEncoding::Float32 => (WAVE_FORMAT_IEEE_FLOAT as u16, 32),
            SampleEncoding::Int16 => (WAVE_FORMAT_PCM as u16, 16),
            SampleEncoding::Int24 => (WAVE_FORMAT_PCM as u16, 24),
            SampleEncoding::Int32 => (WAVE_FORMAT_PCM as u16, 32),
        };
        let block_align = channels * (bits_per_sample / 8);
        let avg_bytes_per_sec = sample_rate.saturating_mul(block_align as u32);
        WAVEFORMATEX {
            wFormatTag: tag,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: bits_per_sample,
            cbSize: 0,
        }
    }

    unsafe fn parse_wave_format(fmt_ptr: *const WAVEFORMATEX) -> Result<CaptureFormat, String> {
        if fmt_ptr.is_null() {
            return Err("mix format pointer was null".to_string());
        }
        let base = ptr::read_unaligned(fmt_ptr);
        let tag = base.wFormatTag as u32;
        let channels = base.nChannels;
        let sample_rate = base.nSamplesPerSec;
        let bits = base.wBitsPerSample;
        let block_align = base.nBlockAlign as usize;

        if channels == 0 || sample_rate == 0 || block_align == 0 {
            return Err(format!(
                "invalid mix format: ch={channels}, sr={sample_rate}, align={block_align}"
            ));
        }

        let encoding = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
            SampleEncoding::Float32
        } else if tag == WAVE_FORMAT_PCM {
            match bits {
                16 => SampleEncoding::Int16,
                24 => SampleEncoding::Int24,
                32 => SampleEncoding::Int32,
                _ => return Err(format!("unsupported PCM bit depth: {bits}")),
            }
        } else if tag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22 {
            let ext = ptr::read_unaligned(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
            let subformat = ext.SubFormat;
            if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                SampleEncoding::Float32
            } else if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                match bits {
                    16 => SampleEncoding::Int16,
                    24 => SampleEncoding::Int24,
                    32 => SampleEncoding::Int32,
                    _ => return Err(format!("unsupported extensible PCM bit depth: {bits}")),
                }
            } else {
                return Err(format!(
                    "unsupported WAVEFORMATEXTENSIBLE subformat: {subformat:?} ({bits}-bit)"
                ));
            }
        } else {
            return Err(format!("unsupported wave format tag {tag} ({bits}-bit)"));
        };

        Ok(CaptureFormat {
            sample_rate,
            channels,
            bytes_per_frame: block_align,
            encoding,
        })
    }

    /// Activates a Windows 10 2004+ / Windows 11 process-tree loopback `IAudioClient` targeting
    /// `target_pid` (zero cross-talk from unrelated applications).
    fn try_open_process_loopback(
        target_pid: u32,
        stop: &StopSignal,
    ) -> Result<ActiveLoopback, String> {
        let done_event = Arc::new(EventHandle::create(true)?);
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationCompletionHandler {
            event: Arc::clone(&done_event),
        }
        .into();

        let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: target_pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };

        // Wrap in ManuallyDrop so PROPVARIANT::drop never calls PropVariantClear/CoTaskMemFree
        // on our stack-borrowed AUDIOCLIENT_ACTIVATION_PARAMS pointer.
        let prop_variant = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&mut activation_params
                                as *mut AUDIOCLIENT_ACTIVATION_PARAMS)
                                as *mut u8,
                        },
                    },
                }),
            },
        });

        let async_op = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*prop_variant as *const PROPVARIANT),
                &handler,
            )
        }
        .map_err(|e| format!("ActivateAudioInterfaceAsync failed: {e}"))?;

        let wait_handles = [done_event.as_handle(), stop.event_handle()];
        let wait_res = unsafe { WaitForMultipleObjects(&wait_handles, false, 3000) };
        if wait_res != WAIT_OBJECT_0 {
            return Err("process loopback activation cancelled or timed out".to_string());
        }

        let mut activate_hr = HRESULT(0);
        let mut activated_unknown: Option<IUnknown> = None;
        unsafe { async_op.GetActivateResult(&mut activate_hr, &mut activated_unknown) }
            .map_err(|e| format!("GetActivateResult failed: {e}"))?;
        activate_hr
            .ok()
            .map_err(|e| format!("process loopback activation result error: {e}"))?;

        let audio_client: IAudioClient = activated_unknown
            .ok_or_else(|| "activated process loopback interface was null".to_string())?
            .cast()
            .map_err(|e| format!("cast to IAudioClient failed: {e}"))?;

        // Process Loopback IAudioClient does NOT implement GetMixFormat (returns E_NOTIMPL);
        // initialize directly with a supported PCM/float format.
        let candidates = [
            (48000_u32, 2_u16, SampleEncoding::Float32),
            (44100_u32, 2_u16, SampleEncoding::Float32),
            (48000_u32, 2_u16, SampleEncoding::Int16),
            (44100_u32, 2_u16, SampleEncoding::Int16),
        ];

        let mut chosen_format: Option<CaptureFormat> = None;
        let mut last_err = String::new();
        for (sr, ch, enc) in candidates {
            let wfx = make_waveformat(sr, ch, enc);
            let init_res = unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    200_000, // 20 ms buffer in 100 ns units
                    0,
                    &wfx as *const WAVEFORMATEX,
                    None,
                )
            };
            if init_res.is_ok() {
                let bytes_per_frame = wfx.nBlockAlign as usize;
                chosen_format = Some(CaptureFormat {
                    sample_rate: sr,
                    channels: ch,
                    bytes_per_frame,
                    encoding: enc,
                });
                break;
            }
            if let Err(e) = init_res {
                last_err = format!("{e}");
            }
        }

        let format = chosen_format
            .ok_or_else(|| format!("process loopback Initialize failed: {last_err}"))?;

        let sample_ready_event = EventHandle::create(false)?;
        unsafe { audio_client.SetEventHandle(sample_ready_event.as_handle()) }
            .map_err(|e| format!("process loopback SetEventHandle failed: {e}"))?;

        let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
            .map_err(|e| format!("process loopback GetService(IAudioCaptureClient) failed: {e}"))?;

        unsafe { audio_client.Start() }
            .map_err(|e| format!("process loopback Start failed: {e}"))?;

        Ok(ActiveLoopback {
            audio_client,
            capture_client,
            format,
            sample_ready_event: Some(sample_ready_event),
        })
    }

    /// Fallback: captures loopback audio from the system's default render endpoint via WASAPI
    /// `AUDCLNT_STREAMFLAGS_LOOPBACK`.
    fn try_open_device_loopback() -> Result<ActiveLoopback, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {e}"))?;

        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) })
            .map_err(|e| format!("GetDefaultAudioEndpoint(eRender) failed: {e}"))?;

        let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IMMDevice::Activate(IAudioClient) failed: {e}"))?;

        let mix_ptr = unsafe { audio_client.GetMixFormat() }
            .map_err(|e| format!("GetMixFormat failed: {e}"))?;
        let _mix_guard = CoTaskMemGuard(mix_ptr as *const c_void);

        let format = unsafe { parse_wave_format(mix_ptr) }?;

        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                1_000_000, // 100 ms buffer in 100 ns units
                0,
                mix_ptr,
                None,
            )
        }
        .map_err(|e| format!("device loopback Initialize failed: {e}"))?;

        let capture_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
            .map_err(|e| format!("device loopback GetService(IAudioCaptureClient) failed: {e}"))?;

        unsafe { audio_client.Start() }
            .map_err(|e| format!("device loopback Start failed: {e}"))?;

        Ok(ActiveLoopback {
            audio_client,
            capture_client,
            format,
            sample_ready_event: None,
        })
    }

    fn run_capture_session(
        active: ActiveLoopback,
        bus: &SharedAudioBus,
        stop: &StopSignal,
    ) -> Result<(), String> {
        let mut pcm_scratch: Vec<f32> = Vec::new();
        let mut last_audio_at = Instant::now();
        let mut last_decay_at = Instant::now();
        let mut has_live_bars = false;
        let silent_flag = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;

        let result: Result<(), String> = loop {
            if stop.is_stopped() {
                break Ok(());
            }

            if let Some(ref ready_ev) = active.sample_ready_event {
                let handles = [stop.event_handle(), ready_ev.as_handle()];
                let wait_res = unsafe { WaitForMultipleObjects(&handles, false, 20) };
                if wait_res == WAIT_OBJECT_0 {
                    break Ok(());
                }
                if wait_res != WAIT_TIMEOUT && wait_res != windows::Win32::Foundation::WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                    break Err(format!("WaitForMultipleObjects returned {wait_res:?}"));
                }
            } else {
                let wait_res = unsafe { WaitForSingleObject(stop.event_handle(), 16) };
                if wait_res == WAIT_OBJECT_0 {
                    break Ok(());
                }
            }

            if stop.is_stopped() {
                break Ok(());
            }

            let mut got_signal = false;
            let drain_res: Result<(), String> = loop {
                let packet_frames = match unsafe { active.capture_client.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(e) => break Err(format!("GetNextPacketSize failed: {e}")),
                };
                if packet_frames == 0 {
                    break Ok(());
                }

                let mut data_ptr: *mut u8 = ptr::null_mut();
                let mut num_frames: u32 = 0;
                let mut flags: u32 = 0;
                if let Err(e) = unsafe {
                    active.capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        None,
                        None,
                    )
                } {
                    break Err(format!("GetBuffer failed: {e}"));
                }

                let is_silent = (flags & silent_flag) != 0;
                if num_frames > 0 && !is_silent && !data_ptr.is_null() {
                    let byte_len = (num_frames as usize).saturating_mul(active.format.bytes_per_frame);
                    if byte_len > 0 {
                        let raw_bytes = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                        let non_zero =
                            decode_pcm_bytes(raw_bytes, active.format.encoding, &mut pcm_scratch);
                        if non_zero && !pcm_scratch.is_empty() {
                            // SharedAudioBus applies external_vis_volume inverse gain compensation
                            // so lowering Soloist's volume does not shrink the Winamp visualizer.
                            bus.push_vis_samples_with_rate(
                                &pcm_scratch,
                                active.format.channels,
                                active.format.sample_rate,
                            );
                            got_signal = true;
                            last_audio_at = Instant::now();
                        }
                    }
                }

                if let Err(e) = unsafe { active.capture_client.ReleaseBuffer(num_frames) } {
                    break Err(format!("ReleaseBuffer failed: {e}"));
                }
            };

            if let Err(e) = drain_res {
                break Err(e);
            }

            if got_signal {
                has_live_bars = true;
            } else if has_live_bars
                && last_audio_at.elapsed() >= Duration::from_millis(33)
                && last_decay_at.elapsed() >= Duration::from_millis(33)
            {
                bus.decay_vis();
                last_decay_at = Instant::now();
                let snap = bus.vis_snapshot();
                has_live_bars = snap.spectrum_bars.iter().any(|&v| v > 0.0)
                    || snap.spectrum_peaks.iter().any(|&v| v > 0.0)
                    || snap.oscilloscope.iter().any(|&v| v.abs() > 1e-4);
            }
        };

        unsafe {
            let _ = active.audio_client.Stop();
        }
        result
    }

    fn run_loopback_worker(target_pid: u32, bus: SharedAudioBus, stop: Arc<StopSignal>) {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }

        let _com = match ComGuard::init_mta() {
            Ok(g) => g,
            Err(_) => return,
        };

        while !stop.is_stopped() {
            let session = match try_open_process_loopback(target_pid, &stop) {
                Ok(active) => Ok(active),
                Err(_) if stop.is_stopped() => break,
                Err(_) => try_open_device_loopback(),
            };
            if stop.is_stopped() {
                if let Ok(active) = session {
                    unsafe {
                        let _ = active.audio_client.Stop();
                    }
                }
                break;
            }

            match session {
                Ok(active) => {
                    if run_capture_session(active, &bus, &stop).is_err() && !stop.is_stopped() {
                        // Brief interruptible backoff before re-opening after a device change.
                        stop.sleep_interruptible_ms(250);
                    }
                }
                Err(_) => {
                    // Audio endpoint unavailable (e.g. headless machine); retry lazily.
                    stop.sleep_interruptible_ms(500);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn probe_process_loopback(target_pid: u32) -> Result<(u32, u16, SampleEncoding, bool), String> {
        let _com = ComGuard::init_mta()?;
        let stop = StopSignal::new()?;
        let active = try_open_process_loopback(target_pid, &stop)?;
        let info = (
            active.format.sample_rate,
            active.format.channels,
            active.format.encoding,
            active.sample_ready_event.is_some(),
        );
        unsafe {
            let _ = active.audio_client.Stop();
        }
        Ok(info)
    }

    #[cfg(test)]
    pub(super) fn probe_device_loopback() -> Result<(u32, u16, SampleEncoding), String> {
        let _com = ComGuard::init_mta()?;
        let active = try_open_device_loopback()?;
        let info = (
            active.format.sample_rate,
            active.format.channels,
            active.format.encoding,
        );
        unsafe {
            let _ = active.audio_client.Stop();
        }
        Ok(info)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use crate::external_pcm::SharedAudioBus;

    pub(super) struct TapState {
        target_pid: Option<u32>,
    }

    impl TapState {
        pub(super) fn new() -> Self {
            Self { target_pid: None }
        }

        pub(super) fn target_pid(&self) -> Option<u32> {
            self.target_pid
        }

        pub(super) fn is_active(&self) -> bool {
            false
        }

        pub(super) fn set_target_pid(&mut self, pid: Option<u32>, bus: &SharedAudioBus) {
            let prev = self.target_pid;
            if prev == pid {
                return;
            }
            self.target_pid = pid;
            if pid.is_none() && prev.is_some() {
                bus.clear_vis();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_pcm_bytes, SampleEncoding};

    #[test]
    fn decode_pcm_bytes_handles_float32_and_int16_formats() {
        let mut out = Vec::new();

        // 32-bit IEEE float (including NaN sanitization)
        let mut f32_bytes = Vec::new();
        for &v in &[0.5_f32, -0.25_f32, f32::NAN, 0.75_f32] {
            f32_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let has_sig = decode_pcm_bytes(&f32_bytes, SampleEncoding::Float32, &mut out);
        assert!(has_sig);
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!((out[1] + 0.25).abs() < 1e-6);
        assert_eq!(out[2], 0.0);
        assert!((out[3] - 0.75).abs() < 1e-6);

        // 16-bit PCM
        let mut i16_bytes = Vec::new();
        for &v in &[16384_i16, -16384_i16, 0_i16, 32767_i16] {
            i16_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let has_sig_i16 = decode_pcm_bytes(&i16_bytes, SampleEncoding::Int16, &mut out);
        assert!(has_sig_i16);
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.5).abs() < 1e-5);
        assert!((out[1] + 0.5).abs() < 1e-5);
        assert_eq!(out[2], 0.0);
        assert!(out[3] > 0.999 && out[3] <= 1.0);

        // Silent float32 buffer reports false
        let zeros = [0u8; 16];
        assert!(!decode_pcm_bytes(&zeros, SampleEncoding::Float32, &mut out));
        assert_eq!(out, vec![0.0, 0.0, 0.0, 0.0]);

        // 24-bit and 32-bit signed PCM
        let i24_bytes: [u8; 6] = [0x00, 0x00, 0x40, 0x00, 0x00, 0xC0]; // +0.5, -0.5
        assert!(decode_pcm_bytes(&i24_bytes, SampleEncoding::Int24, &mut out));
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.5).abs() < 1e-5);
        assert!((out[1] + 0.5).abs() < 1e-5);

        let mut i32_bytes = Vec::new();
        i32_bytes.extend_from_slice(&(1_073_741_824_i32).to_le_bytes()); // +0.5
        i32_bytes.extend_from_slice(&(-1_073_741_824_i32).to_le_bytes()); // -0.5
        assert!(decode_pcm_bytes(&i32_bytes, SampleEncoding::Int32, &mut out));
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.5).abs() < 1e-5);
        assert!((out[1] + 0.5).abs() < 1e-5);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_process_loopback_activates_cleanly_on_supported_os() {
        // Probe both WASAPI Process Loopback and render-device loopback fallback against our PID.
        // On headless CI without an active audio service, WASAPI endpoints may return Err, so we
        // verify clean non-panicking behavior and validate format/event setup when available.
        let proc_res = super::imp::probe_process_loopback(std::process::id());
        if let Ok((sr, ch, _enc, event_driven)) = proc_res {
            assert!(sr >= 8000);
            assert!(ch >= 1);
            assert!(event_driven, "process loopback should use event-driven wakeup");
        }

        let dev_res = super::imp::probe_device_loopback();
        if let Ok((sr, ch, _enc)) = dev_res {
            assert!(sr >= 8000);
            assert!(ch >= 1);
        }
    }
}
