use crate::audio::{AudioEngine, AudioStatus};
use crate::settings::{
    load_settings, resolve_settings_path, sanitize_timer_minutes, sanitize_tone_hz, sanitize_volume,
    save_settings_atomic, Preset, Settings, WindowBounds,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub const STATE_CHANGED_EVENT: &str = "focusnoise://state-changed";
const SETTINGS_DEBOUNCE: Duration = Duration::from_millis(120);
const WINDOW_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateSnapshot {
    pub preset: Preset,
    pub volume: f64,
    pub tone_hz: f64,
    pub timer_minutes: u32,
    pub fade_out_on_timer: bool,
    pub is_playing: bool,
    pub remaining_sec: u32,
    pub audio_device_name: Option<String>,
    pub last_error: Option<String>,
    pub revision: u64,
}

struct CoreState {
    settings: Settings,
    is_playing: bool,
    remaining_sec: u32,
    next_tick_at: Option<Instant>,
    audio_device_name: Option<String>,
    last_error: Option<String>,
    revision: u64,
    last_normal_bounds: Option<WindowBounds>,
}

impl CoreState {
    fn snapshot(&self) -> AppStateSnapshot {
        AppStateSnapshot {
            preset: self.settings.preset,
            volume: self.settings.volume,
            tone_hz: self.settings.tone_hz,
            timer_minutes: self.settings.timer_minutes,
            fade_out_on_timer: self.settings.fade_out_on_timer,
            is_playing: self.is_playing,
            remaining_sec: self.remaining_sec,
            audio_device_name: self.audio_device_name.clone(),
            last_error: self.last_error.clone(),
            revision: self.revision,
        }
    }
}

struct SaveQueue {
    deadline: Option<Instant>,
    pending: Option<Settings>,
    shutdown: bool,
}

struct TimerSignal {
    shutdown: bool,
}

pub struct AppController {
    settings_path: PathBuf,
    state: Mutex<CoreState>,
    app_handle: RwLock<Option<AppHandle>>,
    audio: Mutex<AudioEngine>,
    save_pair: Arc<(Mutex<SaveQueue>, Condvar)>,
    timer_pair: Arc<(Mutex<TimerSignal>, Condvar)>,
    save_worker: Mutex<Option<JoinHandle<()>>>,
    timer_worker: Mutex<Option<JoinHandle<()>>>,
}

impl AppController {
    pub fn new() -> Arc<Self> {
        let settings_path = resolve_settings_path();
        let settings = load_settings(&settings_path);
        let initial_bounds = settings.window.clone();
        let initial_preset = settings.preset;
        let initial_volume = settings.volume;
        let initial_tone_hz = settings.tone_hz;
        let initial_remaining = settings.timer_minutes * 60;

        let save_pair = Arc::new((
            Mutex::new(SaveQueue {
                deadline: None,
                pending: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let timer_pair = Arc::new((Mutex::new(TimerSignal { shutdown: false }), Condvar::new()));

        let controller: Arc<AppController> = Arc::new_cyclic(|weak: &std::sync::Weak<AppController>| {
            let weak_audio = weak.clone();
            let audio = AudioEngine::spawn(
                initial_preset,
                initial_volume,
                initial_tone_hz,
                move |status: AudioStatus| {
                    if let Some(ctrl) = weak_audio.upgrade() {
                        ctrl.on_audio_status(status);
                    }
                },
            );

            AppController {
                settings_path: settings_path.clone(),
                state: Mutex::new(CoreState {
                    settings,
                    is_playing: false,
                    remaining_sec: initial_remaining,
                    next_tick_at: None,
                    audio_device_name: None,
                    last_error: None,
                    revision: 1,
                    last_normal_bounds: initial_bounds,
                }),
                app_handle: RwLock::new(None),
                audio: Mutex::new(audio),
                save_pair: Arc::clone(&save_pair),
                timer_pair: Arc::clone(&timer_pair),
                save_worker: Mutex::new(None),
                timer_worker: Mutex::new(None),
            }
        });

        // Start debounced settings persistence worker.
        let save_ctrl_path = controller.settings_path.clone();
        let save_pair_bg = Arc::clone(&controller.save_pair);
        let save_handle = thread::Builder::new()
            .name("settings-saver".to_string())
            .spawn(move || {
                save_worker_loop(save_ctrl_path, save_pair_bg);
            })
            .expect("failed to spawn settings-saver thread");
        *controller.save_worker.lock().unwrap() = Some(save_handle);

        // Start Instant-based drift-free timer worker.
        let timer_ctrl = Arc::downgrade(&controller);
        let timer_pair_bg = Arc::clone(&controller.timer_pair);
        let timer_handle = thread::Builder::new()
            .name("timer-worker".to_string())
            .spawn(move || {
                timer_worker_loop(timer_ctrl, timer_pair_bg);
            })
            .expect("failed to spawn timer-worker thread");
        *controller.timer_worker.lock().unwrap() = Some(timer_handle);

        controller
    }

    pub fn attach_app_handle(&self, handle: AppHandle) {
        *self.app_handle.write().unwrap() = Some(handle);
    }

    pub fn initial_window_bounds(&self) -> Option<WindowBounds> {
        self.state.lock().unwrap().settings.window.clone()
    }

    pub fn last_normal_bounds(&self) -> Option<WindowBounds> {
        self.state.lock().unwrap().last_normal_bounds.clone()
    }

    pub fn get_state(&self) -> AppStateSnapshot {
        self.state.lock().unwrap().snapshot()
    }

    fn emit_snapshot(&self, snap: &AppStateSnapshot) {
        if let Some(handle) = self.app_handle.read().unwrap().as_ref() {
            let _ = handle.emit(STATE_CHANGED_EVENT, snap);
        }
    }

    fn schedule_save(&self, settings: Settings, delay: Duration) {
        let (lock, cvar) = &*self.save_pair;
        let mut guard = lock.lock().unwrap();
        let target_deadline = Instant::now() + delay;
        guard.deadline = Some(match guard.deadline {
            Some(existing) if existing < target_deadline => existing,
            _ => target_deadline,
        });
        guard.pending = Some(settings);
        cvar.notify_all();
    }

    fn wake_timer(&self) {
        let (_lock, cvar) = &*self.timer_pair;
        cvar.notify_all();
    }

    fn on_audio_status(&self, status: AudioStatus) {
        let snap = {
            let mut st = self.state.lock().unwrap();
            if st.audio_device_name == status.device_name && st.last_error == status.last_error {
                return;
            }
            st.audio_device_name = status.device_name;
            st.last_error = status.last_error;
            st.revision += 1;
            st.snapshot()
        };
        self.emit_snapshot(&snap);
    }

    pub fn toggle_playback(&self, emit: bool) -> AppStateSnapshot {
        let target_playing = !self.state.lock().unwrap().is_playing;
        self.set_playing(target_playing, emit)
    }

    pub fn set_playing(&self, playing: bool, emit: bool) -> AppStateSnapshot {
        let snap = {
            let mut st = self.state.lock().unwrap();
            if st.is_playing == playing {
                return st.snapshot();
            }

            st.is_playing = playing;
            if playing {
                if st.settings.timer_minutes > 0 {
                    if st.remaining_sec == 0 {
                        st.remaining_sec = st.settings.timer_minutes * 60;
                    }
                    st.next_tick_at = Some(Instant::now() + Duration::from_secs(1));
                } else {
                    st.remaining_sec = 0;
                    st.next_tick_at = None;
                }
            } else {
                st.next_tick_at = None;
            }

            st.revision += 1;
            st.snapshot()
        };

        {
            let audio = self.audio.lock().unwrap();
            if playing {
                audio.start(0.04);
            } else {
                audio.stop(0.05);
            }
        }
        self.wake_timer();
        if emit {
            self.emit_snapshot(&snap);
        }
        snap
    }

    pub fn set_preset(&self, preset: Preset) -> AppStateSnapshot {
        let (snap, settings, volume, tone_hz) = {
            let mut st = self.state.lock().unwrap();
            st.settings.preset = preset;
            st.revision += 1;
            (
                st.snapshot(),
                st.settings.clone(),
                st.settings.volume,
                st.settings.tone_hz,
            )
        };
        self.audio
            .lock()
            .unwrap()
            .update_params(preset, volume, tone_hz);
        self.schedule_save(settings, SETTINGS_DEBOUNCE);
        snap
    }

    pub fn set_volume(&self, volume: f64) -> AppStateSnapshot {
        let clean_vol = sanitize_volume(volume);
        let (snap, settings, preset, tone_hz) = {
            let mut st = self.state.lock().unwrap();
            st.settings.volume = clean_vol;
            st.revision += 1;
            (
                st.snapshot(),
                st.settings.clone(),
                st.settings.preset,
                st.settings.tone_hz,
            )
        };
        self.audio
            .lock()
            .unwrap()
            .update_params(preset, clean_vol, tone_hz);
        self.schedule_save(settings, SETTINGS_DEBOUNCE);
        snap
    }

    pub fn set_tone_hz(&self, tone_hz: f64) -> AppStateSnapshot {
        let clean_tone = sanitize_tone_hz(tone_hz);
        let (snap, settings, preset, volume) = {
            let mut st = self.state.lock().unwrap();
            st.settings.tone_hz = clean_tone;
            st.revision += 1;
            (
                st.snapshot(),
                st.settings.clone(),
                st.settings.preset,
                st.settings.volume,
            )
        };
        self.audio
            .lock()
            .unwrap()
            .update_params(preset, volume, clean_tone);
        self.schedule_save(settings, SETTINGS_DEBOUNCE);
        snap
    }

    pub fn set_timer_minutes(&self, minutes: u32) -> AppStateSnapshot {
        let clean_min = sanitize_timer_minutes(minutes);
        let (snap, settings) = {
            let mut st = self.state.lock().unwrap();
            st.settings.timer_minutes = clean_min;
            st.remaining_sec = clean_min * 60;
            if st.is_playing && clean_min > 0 {
                st.next_tick_at = Some(Instant::now() + Duration::from_secs(1));
            } else {
                st.next_tick_at = None;
            }
            st.revision += 1;
            (st.snapshot(), st.settings.clone())
        };
        self.wake_timer();
        self.schedule_save(settings, SETTINGS_DEBOUNCE);
        snap
    }

    pub fn set_fade_out_on_timer(&self, enabled: bool) -> AppStateSnapshot {
        let (snap, settings) = {
            let mut st = self.state.lock().unwrap();
            st.settings.fade_out_on_timer = enabled;
            st.revision += 1;
            (st.snapshot(), st.settings.clone())
        };
        self.schedule_save(settings, SETTINGS_DEBOUNCE);
        snap
    }

    pub fn update_window_bounds(&self, bounds: WindowBounds, immediate: bool) {
        let settings = {
            let mut st = self.state.lock().unwrap();
            if !bounds.maximized {
                st.last_normal_bounds = Some(bounds.clone());
            }
            st.settings.window = Some(bounds);
            st.settings.clone()
        };
        if immediate {
            let _ = save_settings_atomic(&self.settings_path, &settings);
        } else {
            self.schedule_save(settings, WINDOW_SAVE_DEBOUNCE);
        }
    }

    pub fn flush_settings_sync(&self) {
        let settings = {
            let (lock, _cvar) = &*self.save_pair;
            let mut guard = lock.lock().unwrap();
            guard.deadline = None;
            guard.pending.take()
        };
        let to_write = settings.unwrap_or_else(|| self.state.lock().unwrap().settings.clone());
        let _ = save_settings_atomic(&self.settings_path, &to_write);
    }

    pub fn shutdown(&self) {
        // Stop timer worker.
        {
            let (lock, cvar) = &*self.timer_pair;
            lock.lock().unwrap().shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.timer_worker.lock().unwrap().take() {
            let _ = handle.join();
        }

        // Flush settings and stop save worker.
        self.flush_settings_sync();
        {
            let (lock, cvar) = &*self.save_pair;
            lock.lock().unwrap().shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.save_worker.lock().unwrap().take() {
            let _ = handle.join();
        }

        // Fade out audio (50ms) and cleanly release WASAPI stream.
        self.audio.lock().unwrap().shutdown();
    }

    fn next_timer_wait(&self) -> Option<Duration> {
        let st = self.state.lock().unwrap();
        if !st.is_playing || st.settings.timer_minutes == 0 {
            return None;
        }
        let deadline = st.next_tick_at?;
        let now = Instant::now();
        Some(if deadline > now {
            deadline - now
        } else {
            Duration::ZERO
        })
    }

    fn handle_timer_tick(&self) {
        let mut expired_fade_sec: Option<f32> = None;
        let snap = {
            let mut st = self.state.lock().unwrap();
            if !st.is_playing || st.settings.timer_minutes == 0 {
                return;
            }
            let Some(deadline) = st.next_tick_at else {
                return;
            };
            let now = Instant::now();
            if now < deadline {
                return;
            }

            if st.remaining_sec > 0 {
                st.remaining_sec -= 1;
            }
            if st.remaining_sec == 0 {
                st.is_playing = false;
                st.next_tick_at = None;
                expired_fade_sec = Some(if st.settings.fade_out_on_timer {
                    1.8
                } else {
                    0.05
                });
            } else {
                // Schedule next tick relative to previous deadline to prevent drift.
                let mut next = deadline + Duration::from_secs(1);
                if next < now {
                    next = now + Duration::from_secs(1);
                }
                st.next_tick_at = Some(next);
            }
            st.revision += 1;
            st.snapshot()
        };

        if let Some(fade_sec) = expired_fade_sec {
            let audio = self.audio.lock().unwrap();
            audio.trigger_chime();
            audio.stop(fade_sec);
        }
        self.emit_snapshot(&snap);
    }
}

fn save_worker_loop(path: PathBuf, pair: Arc<(Mutex<SaveQueue>, Condvar)>) {
    let (lock, cvar) = &*pair;
    loop {
        let to_save = {
            let mut guard = lock.lock().unwrap();
            loop {
                if guard.shutdown {
                    return;
                }
                match guard.deadline {
                    None => {
                        guard = cvar.wait(guard).unwrap();
                    }
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            guard.deadline = None;
                            break guard.pending.take();
                        }
                        let (g, _) = cvar.wait_timeout(guard, deadline - now).unwrap();
                        guard = g;
                    }
                }
            }
        };

        if let Some(settings) = to_save {
            let _ = save_settings_atomic(&path, &settings);
        }
    }
}

fn timer_worker_loop(ctrl_weak: std::sync::Weak<AppController>, pair: Arc<(Mutex<TimerSignal>, Condvar)>) {
    let (lock, cvar) = &*pair;
    loop {
        let Some(ctrl) = ctrl_weak.upgrade() else {
            return;
        };

        let wait_dur = ctrl.next_timer_wait();
        let should_tick = {
            let guard = lock.lock().unwrap();
            if guard.shutdown {
                return;
            }
            match wait_dur {
                None => {
                    let g = cvar.wait(guard).unwrap();
                    if g.shutdown {
                        return;
                    }
                    false
                }
                Some(Duration::ZERO) => true,
                Some(d) => {
                    let (g, res) = cvar.wait_timeout(guard, d).unwrap();
                    if g.shutdown {
                        return;
                    }
                    res.timed_out()
                }
            }
        };

        if should_tick {
            ctrl.handle_timer_tick();
        }
    }
}
