mod cache;
mod engine;
pub mod foreground;
mod hub;
mod job;
mod metainfo;
mod settings;
mod sources;
mod storage;
mod swarm;
mod webseed;

#[cfg(test)]
mod tests;

use std::{
    ffi::{CStr, CString, c_char},
    sync::OnceLock,
};
use tokio::runtime::Runtime;

static APP: OnceLock<(Runtime, engine::Engine)> = OnceLock::new();

fn output(s: String) -> *mut c_char {
    CString::new(s.replace('\0', "�")).unwrap().into_raw()
}

// SAFETY: the Swift caller lends a NUL-terminated UTF-8 string for this call only.
// Return strings are owned by Rust and released exactly once with hf_free.
#[unsafe(no_mangle)]
unsafe extern "C" fn hf_start(folder: *const c_char) -> *mut c_char {
    let start = || -> anyhow::Result<()> {
        let folder = unsafe { CStr::from_ptr(folder) }.to_str()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()?;
        let guard = runtime.enter();
        let engine = engine::Engine::new(folder.into(), hub::Hub::new()?)?;
        drop(guard);
        anyhow::ensure!(
            APP.set((runtime, engine)).is_ok(),
            "HF Torrent is already running"
        );
        Ok(())
    };
    match start() {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => output(format!("{e:#}")),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hf_send(command: *const c_char) {
    if let Some((_, engine)) = APP.get() {
        engine.send(&unsafe { CStr::from_ptr(command) }.to_string_lossy());
    }
}

#[unsafe(no_mangle)]
extern "C" fn hf_checkpoint() {
    if let Some((_, engine)) = APP.get() {
        engine.checkpoint();
    }
}

#[unsafe(no_mangle)]
extern "C" fn hf_poll() -> *mut c_char {
    APP.get()
        .map(|(_, engine)| output(engine.poll()))
        .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn hf_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}
