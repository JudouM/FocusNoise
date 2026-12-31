#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod cli;
mod controller;
mod dsp;
mod ipc_pipe;
mod settings;
mod window_state;

use cli::{parse_cli_args, CliMode, RemoteAction};
use controller::{AppController, AppStateSnapshot};
use ipc_pipe::{acquire_single_instance, send_command, PipeAction, PipeServer};
use settings::Preset;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Manager, RunEvent, State, WindowEvent};
use window_state::{is_geometry_event, restore_window, snapshot_window_bounds};

#[tauri::command]
fn get_state(ctrl: State<'_, Arc<AppController>>) -> AppStateSnapshot {
    ctrl.get_state()
}

#[tauri::command]
fn toggle_playback(ctrl: State<'_, Arc<AppController>>) -> AppStateSnapshot {
    ctrl.toggle_playback(false)
}

#[tauri::command]
fn set_playing(ctrl: State<'_, Arc<AppController>>, playing: bool) -> AppStateSnapshot {
    ctrl.set_playing(playing, false)
}

#[tauri::command]
fn set_preset(ctrl: State<'_, Arc<AppController>>, preset: Preset) -> AppStateSnapshot {
    ctrl.set_preset(preset)
}

#[tauri::command]
fn set_volume(ctrl: State<'_, Arc<AppController>>, volume: f64) -> AppStateSnapshot {
    ctrl.set_volume(volume)
}

#[tauri::command]
fn set_tone_hz(ctrl: State<'_, Arc<AppController>>, tone_hz: f64) -> AppStateSnapshot {
    ctrl.set_tone_hz(tone_hz)
}

#[tauri::command]
fn set_timer_minutes(ctrl: State<'_, Arc<AppController>>, minutes: u32) -> AppStateSnapshot {
    ctrl.set_timer_minutes(minutes)
}

#[tauri::command]
fn set_fade_out_on_timer(ctrl: State<'_, Arc<AppController>>, enabled: bool) -> AppStateSnapshot {
    ctrl.set_fade_out_on_timer(enabled)
}

fn focus_main_window(app: &tauri::AppHandle) {
    let app_for_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_for_main.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_cli_args(&args) {
        CliMode::InvalidArgs => return ExitCode::from(1),
        CliMode::RemoteCommand(RemoteAction::PlayPause) => {
            // Never launch GUI when not running; always exit 0.
            let _ = send_command(PipeAction::PlayPause, Duration::from_millis(500));
            return ExitCode::SUCCESS;
        }
        CliMode::LaunchGui => {}
    }

    let Some(_instance_guard) = acquire_single_instance() else {
        // Another instance is already running: bring it to foreground and exit 0.
        let _ = send_command(PipeAction::Focus, Duration::from_millis(500));
        return ExitCode::SUCCESS;
    };

    let controller = AppController::new();
    let restoring = Arc::new(AtomicBool::new(true));
    let shutting_down = Arc::new(AtomicBool::new(false));
    let pipe_server_slot: Arc<Mutex<Option<PipeServer>>> = Arc::new(Mutex::new(None));

    let ctrl_setup = Arc::clone(&controller);
    let restoring_setup = Arc::clone(&restoring);
    let pipe_slot_setup = Arc::clone(&pipe_server_slot);

    let ctrl_win = Arc::clone(&controller);
    let restoring_win = Arc::clone(&restoring);

    let ctrl_run = Arc::clone(&controller);
    let shut_run = Arc::clone(&shutting_down);
    let pipe_slot_run = Arc::clone(&pipe_server_slot);

    let app = tauri::Builder::default()
        .manage(controller)
        .invoke_handler(tauri::generate_handler![
            get_state,
            toggle_playback,
            set_playing,
            set_preset,
            set_volume,
            set_tone_hz,
            set_timer_minutes,
            set_fade_out_on_timer,
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            ctrl_setup.attach_app_handle(app_handle.clone());

            if let Some(window) = app.get_webview_window("main") {
                let saved = ctrl_setup.initial_window_bounds();
                restore_window(&window, saved.as_ref());
            }
            restoring_setup.store(false, Ordering::Release);

            let pipe_ctrl = Arc::clone(&ctrl_setup);
            let pipe_app = app_handle.clone();
            if let Ok(server) = PipeServer::start(move |action| match action {
                PipeAction::PlayPause => {
                    let _ = pipe_ctrl.toggle_playback(true);
                }
                PipeAction::Focus => {
                    focus_main_window(&pipe_app);
                }
            }) {
                *pipe_slot_setup.lock().unwrap() = Some(server);
            }

            Ok(())
        })
        .on_window_event(move |window, event| {
            if window.label() != "main" {
                return;
            }
            let Some(webview_win) = window.app_handle().get_webview_window("main") else {
                return;
            };

            if is_geometry_event(event) {
                if restoring_win.load(Ordering::Acquire) {
                    return;
                }
                let prev = ctrl_win.last_normal_bounds();
                if let Some(bounds) = snapshot_window_bounds(&webview_win, prev.as_ref()) {
                    ctrl_win.update_window_bounds(bounds, false);
                }
            } else if matches!(event, WindowEvent::CloseRequested { .. }) {
                if !restoring_win.load(Ordering::Acquire) {
                    let prev = ctrl_win.last_normal_bounds();
                    if let Some(bounds) = snapshot_window_bounds(&webview_win, prev.as_ref()) {
                        ctrl_win.update_window_bounds(bounds, true);
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building FocusNoise Tauri application");

    app.run(move |_app_handle, event| {
        if matches!(event, RunEvent::Exit) && !shut_run.swap(true, Ordering::AcqRel) {
            if let Some(mut server) = pipe_slot_run.lock().unwrap().take() {
                server.stop();
            }
            ctrl_run.shutdown();
        }
    });

    ExitCode::SUCCESS
}
