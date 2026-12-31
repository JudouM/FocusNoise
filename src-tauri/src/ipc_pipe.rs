use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
    PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

const MUTEX_NAME: &str = "Local\\FocusNoise.SingleInstance.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeAction {
    PlayPause,
    Focus,
}

impl PipeAction {
    fn to_wire(self) -> &'static [u8] {
        match self {
            PipeAction::PlayPause => br#"{"action":"play-pause"}"#,
            PipeAction::Focus => br#"{"action":"focus"}"#,
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
        match v.get("action")?.as_str()? {
            "play-pause" => Some(PipeAction::PlayPause),
            "focus" => Some(PipeAction::Focus),
            _ => None,
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn pipe_name() -> String {
    let mut session_id: u32 = 0;
    unsafe {
        let pid = GetCurrentProcessId();
        let _ = ProcessIdToSessionId(pid, &mut session_id);
    }
    format!(r"\\.\pipe\FocusNoise.v1.s{session_id}")
}

/// Holds the single-instance mutex handle until dropped.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

unsafe impl Send for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let name = to_wide(MUTEX_NAME);
    unsafe {
        let handle = CreateMutexW(ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return None;
        }
        Some(SingleInstanceGuard { handle })
    }
}

struct HandleGuard(HANDLE);

unsafe impl Send for HandleGuard {}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub fn send_command(action: PipeAction, timeout: Duration) -> io::Result<bool> {
    let name = to_wide(&pipe_name());
    let deadline = Instant::now() + timeout;

    let pipe_handle = loop {
        unsafe {
            let h = CreateFileW(
                name.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
            if h != INVALID_HANDLE_VALUE {
                break HandleGuard(h);
            }
            let err = GetLastError();
            if err == ERROR_FILE_NOT_FOUND {
                return Ok(false);
            }
            if err == ERROR_PIPE_BUSY {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(false);
                }
                let remain_ms = (deadline - now).as_millis().clamp(1, 300) as u32;
                let _ = WaitNamedPipeW(name.as_ptr(), remain_ms);
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
    };

    let mut payload = action.to_wire().to_vec();
    payload.push(b'\n');

    unsafe {
        let mut written: u32 = 0;
        let ok = WriteFile(
            pipe_handle.0,
            payload.as_ptr(),
            payload.len() as u32,
            &mut written,
            ptr::null_mut(),
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = FlushFileBuffers(pipe_handle.0);

        let mut buf = [0u8; 128];
        let mut read: u32 = 0;
        let ok = ReadFile(
            pipe_handle.0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut read,
            ptr::null_mut(),
        );
        if ok != 0 && read > 0 {
            let reply = String::from_utf8_lossy(&buf[..read as usize]);
            return Ok(reply.contains("\"ok\":true") || reply.contains("\"ok\": true"));
        }
    }

    Ok(true)
}

pub struct PipeServer {
    shutdown_event: usize,
    worker: Option<JoinHandle<()>>,
}

impl PipeServer {
    pub fn start<F>(on_action: F) -> io::Result<Self>
    where
        F: Fn(PipeAction) + Send + Sync + 'static,
    {
        let shutdown_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if shutdown_event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let connect_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if connect_event.is_null() {
            unsafe { CloseHandle(shutdown_event) };
            return Err(io::Error::last_os_error());
        }

        let name = pipe_name();
        let on_action = Arc::new(on_action);
        let shut_raw = shutdown_event as usize;
        let conn_raw = connect_event as usize;

        let worker = thread::Builder::new()
            .name("ipc-pipe-server".to_string())
            .spawn(move || {
                let _shut_keep = HandleGuard(shut_raw as HANDLE);
                let _conn_keep = HandleGuard(conn_raw as HANDLE);
                pipe_server_loop(&name, shut_raw as HANDLE, conn_raw as HANDLE, on_action);
            })?;

        Ok(Self {
            shutdown_event: shut_raw,
            worker: Some(worker),
        })
    }

    pub fn stop(&mut self) {
        unsafe {
            SetEvent(self.shutdown_event as HANDLE);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn pipe_server_loop(
    name: &str,
    shutdown_event: HANDLE,
    connect_event: HANDLE,
    on_action: Arc<dyn Fn(PipeAction) + Send + Sync>,
) {
    let wide_name = to_wide(name);

    loop {
        let pipe = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                4,
                512,
                512,
                500,
                ptr::null(),
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        let pipe_guard = HandleGuard(pipe);

        unsafe {
            ResetEvent(connect_event);
        }
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = connect_event;

        let connected = unsafe {
            let res = ConnectNamedPipe(pipe_guard.0, &mut ov);
            if res != 0 {
                true
            } else {
                match GetLastError() {
                    ERROR_PIPE_CONNECTED => true,
                    ERROR_IO_PENDING => {
                        let handles = [shutdown_event, connect_event];
                        let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX);
                        if wait == WAIT_OBJECT_0 {
                            return;
                        }
                        if wait == WAIT_OBJECT_0 + 1 {
                            let mut transferred: u32 = 0;
                            GetOverlappedResult(pipe_guard.0, &ov, &mut transferred, 0) != 0
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            }
        };

        if !connected {
            continue;
        }

        // Read message, dispatch action, reply {"ok":true}\n.
        let mut buf = [0u8; 512];
        let mut read: u32 = 0;
        let mut ov_rw: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov_rw.hEvent = connect_event;
        unsafe {
            ResetEvent(connect_event);
            let res = ReadFile(
                pipe_guard.0,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                &mut ov_rw,
            );
            let got_data = if res != 0 {
                true
            } else if GetLastError() == ERROR_IO_PENDING {
                let handles = [shutdown_event, connect_event];
                let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, 500);
                if wait == WAIT_OBJECT_0 {
                    return;
                }
                if wait == WAIT_OBJECT_0 + 1 {
                    GetOverlappedResult(pipe_guard.0, &ov_rw, &mut read, 0) != 0
                } else {
                    false
                }
            } else {
                false
            };

            if got_data && read > 0 {
                let msg = String::from_utf8_lossy(&buf[..read as usize]);
                if let Some(action) = PipeAction::from_wire(&msg) {
                    on_action(action);
                    let reply = b"{\"ok\":true}\n";
                    let mut written: u32 = 0;
                    ResetEvent(connect_event);
                    let wres = WriteFile(
                        pipe_guard.0,
                        reply.as_ptr(),
                        reply.len() as u32,
                        &mut written,
                        &mut ov_rw,
                    );
                    if wres == 0 && GetLastError() == ERROR_IO_PENDING {
                        let handles = [shutdown_event, connect_event];
                        let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, 500);
                        if wait == WAIT_OBJECT_0 + 1 {
                            let _ = GetOverlappedResult(pipe_guard.0, &ov_rw, &mut written, 0);
                        }
                    }
                    let _ = FlushFileBuffers(pipe_guard.0);
                }
            }

            let _ = DisconnectNamedPipe(pipe_guard.0);
        }
    }
}
