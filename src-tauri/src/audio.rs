use crate::dsp::{DspCommand, FocusNoiseDsp};
use crate::settings::Preset;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const IDLE_RELEASE_DELAY: Duration = Duration::from_millis(2500);
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const STALL_TIMEOUT: Duration = Duration::from_millis(1500);
const BACKOFF_MS: [u64; 5] = [200, 500, 1000, 2000, 5000];
const COMMAND_QUEUE_CAP: usize = 32;

#[derive(Debug, Clone)]
pub struct AudioStatus {
    pub device_name: Option<String>,
    pub last_error: Option<String>,
}

struct AudioSharedState {
    preset: AtomicU8,
    volume_bits: AtomicU32,
    tone_hz_bits: AtomicU32,
    is_audible: AtomicBool,
    callback_heartbeat: AtomicU64,
    stream_error: AtomicBool,
}

impl AudioSharedState {
    fn new(preset: Preset, volume: f64, tone_hz: f64) -> Self {
        Self {
            preset: AtomicU8::new(preset.as_u8()),
            volume_bits: AtomicU32::new((volume as f32).to_bits()),
            tone_hz_bits: AtomicU32::new((tone_hz as f32).to_bits()),
            is_audible: AtomicBool::new(false),
            callback_heartbeat: AtomicU64::new(0),
            stream_error: AtomicBool::new(false),
        }
    }

    #[inline]
    fn set_params(&self, preset: Preset, volume: f64, tone_hz: f64) {
        self.preset.store(preset.as_u8(), Ordering::Relaxed);
        self.volume_bits
            .store((volume as f32).to_bits(), Ordering::Relaxed);
        self.tone_hz_bits
            .store((tone_hz as f32).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn read_params(&self) -> (Preset, f64, f64) {
        let preset = Preset::from_u8(self.preset.load(Ordering::Relaxed));
        let volume = f32::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f64;
        let tone_hz = f32::from_bits(self.tone_hz_bits.load(Ordering::Relaxed)) as f64;
        (preset, volume, tone_hz)
    }
}

enum AudioMsg {
    Start { fade_in_sec: f32 },
    Stop { fade_out_sec: f32 },
    TriggerChime,
    Shutdown { ack: mpsc::Sender<()> },
}

pub struct AudioEngine {
    shared: Arc<AudioSharedState>,
    tx: mpsc::Sender<AudioMsg>,
    worker: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn spawn<F>(
        initial_preset: Preset,
        initial_volume: f64,
        initial_tone_hz: f64,
        on_status: F,
    ) -> Self
    where
        F: Fn(AudioStatus) + Send + Sync + 'static,
    {
        let shared = Arc::new(AudioSharedState::new(
            initial_preset,
            initial_volume,
            initial_tone_hz,
        ));
        let (tx, rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let on_status = Arc::new(on_status);

        let worker = thread::Builder::new()
            .name("audio-supervisor".to_string())
            .spawn(move || {
                supervisor_loop(worker_shared, rx, on_status);
            })
            .expect("failed to spawn audio-supervisor thread");

        Self {
            shared,
            tx,
            worker: Some(worker),
        }
    }

    pub fn update_params(&self, preset: Preset, volume: f64, tone_hz: f64) {
        self.shared.set_params(preset, volume, tone_hz);
    }

    pub fn start(&self, fade_in_sec: f32) {
        let _ = self.tx.send(AudioMsg::Start { fade_in_sec });
    }

    pub fn stop(&self, fade_out_sec: f32) {
        let _ = self.tx.send(AudioMsg::Stop { fade_out_sec });
    }

    pub fn trigger_chime(&self) {
        let _ = self.tx.send(AudioMsg::TriggerChime);
    }

    pub fn shutdown(&mut self) {
        if let Some(worker) = self.worker.take() {
            let (ack_tx, ack_rx) = mpsc::channel();
            if self.tx.send(AudioMsg::Shutdown { ack: ack_tx }).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_millis(500));
            }
            let _ = worker.join();
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ActiveStream {
    stream: Stream,
    producer: Producer<DspCommand>,
    device_id: Option<DeviceId>,
    device_name: Option<String>,
    last_heartbeat: u64,
    last_heartbeat_at: Instant,
    last_device_check: Instant,
}

impl ActiveStream {
    fn push_cmd(&mut self, cmd: DspCommand) {
        let _ = self.producer.push(cmd);
    }
}

fn fill_buffer<T>(
    data: &mut [T],
    channels: usize,
    dsp: &mut FocusNoiseDsp,
    consumer: &mut Consumer<DspCommand>,
    shared: &AudioSharedState,
) where
    T: SizedSample + FromSample<f32>,
{
    while let Ok(cmd) = consumer.pop() {
        dsp.apply_command(cmd);
    }

    let (preset, volume, tone_hz) = shared.read_params();
    let ch = channels.max(1);

    for frame in data.chunks_mut(ch) {
        let (l, r) = dsp.next_frame(preset, volume, tone_hz);
        if ch == 1 {
            frame[0] = T::from_sample(0.5 * (l + r));
        } else {
            frame[0] = T::from_sample(l);
            frame[1] = T::from_sample(r);
            for sample in &mut frame[2..] {
                *sample = T::EQUILIBRIUM;
            }
        }
    }

    shared.is_audible.store(dsp.is_audible(), Ordering::Release);
    shared.callback_heartbeat.fetch_add(1, Ordering::Relaxed);
}

fn build_output_stream(
    host: &cpal::Host,
    shared: &Arc<AudioSharedState>,
) -> Result<ActiveStream, String> {
    let device = host
        .default_output_device()
        .ok_or_else(|| "出力オーディオデバイスが見つかりません".to_string())?;

    let device_id = device.id().ok();
    let device_name = device.description().ok().map(|d| d.name().to_string());
    let supported = device
        .default_output_config()
        .map_err(|e| format!("出力デバイス設定の取得に失敗しました: {e}"))?;

    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate as f64;
    let channels = config.channels as usize;

    let (preset, volume, tone_hz) = shared.read_params();
    let mut dsp = FocusNoiseDsp::new(sample_rate, preset, volume, tone_hz);
    let (producer, mut consumer) = RingBuffer::<DspCommand>::new(COMMAND_QUEUE_CAP);

    shared.stream_error.store(false, Ordering::Release);
    let err_shared = Arc::clone(shared);
    let err_fn = move |_err: cpal::Error| {
        err_shared.stream_error.store(true, Ordering::Release);
    };

    let data_shared = Arc::clone(shared);
    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |data: &mut [i16], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream(
            config,
            move |data: &mut [u16], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream(
            config,
            move |data: &mut [i32], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        SampleFormat::I24 => device.build_output_stream(
            config,
            move |data: &mut [cpal::I24], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        SampleFormat::U24 => device.build_output_stream(
            config,
            move |data: &mut [cpal::U24], _| {
                fill_buffer(data, channels, &mut dsp, &mut consumer, &data_shared);
            },
            err_fn,
            None,
        ),
        other => {
            return Err(format!("未対応のオーディオサンプル形式です: {other:?}"));
        }
    }
    .map_err(|e| format!("オーディオストリームの作成に失敗しました: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("オーディオストリームの開始に失敗しました: {e}"))?;

    let now = Instant::now();
    let hb = shared.callback_heartbeat.load(Ordering::Relaxed);
    Ok(ActiveStream {
        stream,
        producer,
        device_id,
        device_name,
        last_heartbeat: hb,
        last_heartbeat_at: now,
        last_device_check: now,
    })
}

fn supervisor_loop(
    shared: Arc<AudioSharedState>,
    rx: mpsc::Receiver<AudioMsg>,
    on_status: Arc<dyn Fn(AudioStatus) + Send + Sync>,
) {
    let host = cpal::default_host();
    let mut active: Option<ActiveStream> = None;
    let mut want_playing = false;
    let mut pending_fade_in_sec: f32 = 0.04;
    let mut silent_since: Option<Instant> = None;
    let mut backoff_idx: usize = 0;
    let mut next_retry_at: Option<Instant> = None;
    let mut last_reported_status: (Option<String>, Option<String>) = (None, None);

    let report_status = |device_name: Option<String>,
                         last_error: Option<String>,
                         last_reported: &mut (Option<String>, Option<String>)| {
        if last_reported.0 != device_name || last_reported.1 != last_error {
            last_reported.0 = device_name.clone();
            last_reported.1 = last_error.clone();
            on_status(AudioStatus {
                device_name,
                last_error,
            });
        }
    };

    let ensure_stream = |active: &mut Option<ActiveStream>,
                         backoff_idx: &mut usize,
                         next_retry_at: &mut Option<Instant>,
                         last_reported: &mut (Option<String>, Option<String>)|
     -> bool {
        if active.is_some() {
            return true;
        }
        let now = Instant::now();
        if let Some(deadline) = *next_retry_at {
            if now < deadline {
                return false;
            }
        }
        match build_output_stream(&host, &shared) {
            Ok(st) => {
                let dev_name = st.device_name.clone();
                *active = Some(st);
                *backoff_idx = 0;
                *next_retry_at = None;
                report_status(dev_name, None, last_reported);
                true
            }
            Err(err) => {
                let delay = BACKOFF_MS[(*backoff_idx).min(BACKOFF_MS.len() - 1)];
                *backoff_idx = (*backoff_idx + 1).min(BACKOFF_MS.len() - 1);
                *next_retry_at = Some(now + Duration::from_millis(delay));
                report_status(None, Some(err), last_reported);
                false
            }
        }
    };

    loop {
        let wait_dur = if active.is_some() || want_playing {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(200)
        };

        let mut shutdown_ack: Option<mpsc::Sender<()>> = None;

        match rx.recv_timeout(wait_dur) {
            Ok(first_msg) => {
                let mut msgs = vec![first_msg];
                while let Ok(next) = rx.try_recv() {
                    let is_shutdown = matches!(next, AudioMsg::Shutdown { .. });
                    msgs.push(next);
                    if is_shutdown {
                        break;
                    }
                }
                for m in msgs {
                    match m {
                        AudioMsg::Start { fade_in_sec } => {
                            want_playing = true;
                            pending_fade_in_sec = fade_in_sec;
                            silent_since = None;
                            next_retry_at = None;
                            if ensure_stream(
                                &mut active,
                                &mut backoff_idx,
                                &mut next_retry_at,
                                &mut last_reported_status,
                            ) {
                                if let Some(st) = active.as_mut() {
                                    st.push_cmd(DspCommand::FadeIn {
                                        duration_sec: fade_in_sec,
                                    });
                                }
                            }
                        }
                        AudioMsg::Stop { fade_out_sec } => {
                            want_playing = false;
                            if let Some(st) = active.as_mut() {
                                st.push_cmd(DspCommand::FadeOut {
                                    duration_sec: fade_out_sec,
                                });
                            }
                        }
                        AudioMsg::TriggerChime => {
                            if ensure_stream(
                                &mut active,
                                &mut backoff_idx,
                                &mut next_retry_at,
                                &mut last_reported_status,
                            ) {
                                if let Some(st) = active.as_mut() {
                                    silent_since = None;
                                    st.push_cmd(DspCommand::TriggerChime);
                                }
                            }
                        }
                        AudioMsg::Shutdown { ack } => {
                            shutdown_ack = Some(ack);
                            break;
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if let Some(ack) = shutdown_ack {
            if let Some(st) = active.as_mut() {
                if shared.is_audible.load(Ordering::Acquire) || want_playing {
                    st.push_cmd(DspCommand::FadeOut { duration_sec: 0.05 });
                    thread::sleep(Duration::from_millis(85));
                }
            }
            drop(active.take());
            shared.is_audible.store(false, Ordering::Release);
            let _ = ack.send(());
            break;
        }

        // Supervision checks on active stream.
        let mut need_rebuild = false;
        let now = Instant::now();

        if let Some(st) = active.as_mut() {
            // 1. Immediate error callback reaction.
            if shared.stream_error.swap(false, Ordering::AcqRel) {
                need_rebuild = true;
            }

            // 2. Default output device switch detection while playing.
            if !need_rebuild && want_playing && now.duration_since(st.last_device_check) >= DEVICE_CHECK_INTERVAL {
                st.last_device_check = now;
                if let Some(default_dev) = host.default_output_device() {
                    if let Ok(new_id) = default_dev.id() {
                        if st.device_id.as_ref() != Some(&new_id) {
                            need_rebuild = true;
                        }
                    }
                } else {
                    need_rebuild = true;
                }
            }

            // 3. Silent WASAPI callback stall detection (e.g., sleep / modern standby resume).
            if !need_rebuild {
                let hb = shared.callback_heartbeat.load(Ordering::Relaxed);
                if hb != st.last_heartbeat {
                    st.last_heartbeat = hb;
                    st.last_heartbeat_at = now;
                } else if want_playing && now.duration_since(st.last_heartbeat_at) >= STALL_TIMEOUT {
                    need_rebuild = true;
                }
            }
        }

        if need_rebuild {
            if let Some(old) = active.take() {
                drop(old.stream);
            }
            shared.is_audible.store(false, Ordering::Release);
            next_retry_at = None;
        }

        // 4. Rebuild stream if playback is wanted and stream is missing.
        if want_playing && active.is_none() {
            if ensure_stream(
                &mut active,
                &mut backoff_idx,
                &mut next_retry_at,
                &mut last_reported_status,
            ) {
                if let Some(st) = active.as_mut() {
                    st.push_cmd(DspCommand::FadeIn {
                        duration_sec: pending_fade_in_sec,
                    });
                }
            }
        }

        // Idle stream release after fade-out / chime completes.
        if !want_playing && active.is_some() {
            if !shared.is_audible.load(Ordering::Acquire) {
                let since = silent_since.get_or_insert(now);
                if now.duration_since(*since) >= IDLE_RELEASE_DELAY {
                    drop(active.take());
                    silent_since = None;
                }
            } else {
                silent_since = None;
            }
        } else {
            silent_since = None;
        }
    }
}
