//! Microphone, 16 kHz mono, through an Audio Queue (the system resamples for us).
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::worker::Cmd;

pub static LEVEL: AtomicU32 = AtomicU32::new(0);

const BUFFERS: usize = 8;
const SAMPLES: usize = 800;

pub struct Mic {
    stop: Arc<AtomicBool>,
    pub paused: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    started: Instant,
    health: Arc<Health>,
    _awake: crate::sys::Awake,
}

#[derive(Default)]
struct Health {
    /// Milliseconds after the start at which the last buffer arrived.
    heard_at: AtomicU64,
    /// Something other than pure zeros has arrived.
    sound: AtomicBool,
}

impl Mic {
    /// What is wrong with the microphone, if anything.
    pub fn trouble(&self) -> Option<&'static str> {
        let age = self.started.elapsed().as_millis() as u64;
        if age.saturating_sub(self.health.heard_at.load(Ordering::Relaxed)) > 2000 {
            return Some("The microphone stopped. Check that it is still connected.");
        }
        (age > 3000 && !self.health.sound.load(Ordering::Relaxed)).then_some("The microphone is silent. Is it muted?")
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            // the system may hang while closing a device that went away: whoever waits must not
            let until = Instant::now() + Duration::from_millis(1500);
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                self.paused.store(true, Ordering::SeqCst); // what it still holds is not sent later
                crate::sys::trouble("the microphone did not close within 1.5 seconds");
            }
        }
        LEVEL.store(0, Ordering::Relaxed);
    }
}

/// The microphones, by name. The default one is always used for now.
pub fn devices() -> Vec<String> {
    Vec::new()
}

#[repr(C)]
struct Format {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut c_void,
    size: u32,
    user: *mut c_void,
    packets_capacity: u32,
    packets: *mut c_void,
    packets_count: u32,
}

type Queue = *mut c_void;
type Callback = extern "C" fn(*mut c_void, Queue, *mut Buffer, *const c_void, u32, *const c_void);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewInput(format: *const Format, callback: Callback, user: *mut c_void, run_loop: *const c_void, mode: *const c_void, flags: u32, out: *mut Queue) -> i32;
    fn AudioQueueAllocateBuffer(queue: Queue, bytes: u32, out: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(queue: Queue, buffer: *mut Buffer, packets: u32, descriptions: *const c_void) -> i32;
    fn AudioQueueStart(queue: Queue, start: *const c_void) -> i32;
    fn AudioQueueStop(queue: Queue, immediate: u8) -> i32;
    fn AudioQueueDispose(queue: Queue, immediate: u8) -> i32;
}

/// What the callback needs; it lives as long as the queue.
struct Sink {
    tx: Sender<Cmd>,
    paused: Arc<AtomicBool>,
    health: Arc<Health>,
    started: Instant,
}

extern "C" fn arrived(user: *mut c_void, queue: Queue, buffer: *mut Buffer, _at: *const c_void, _packets: u32, _d: *const c_void) {
    let sink = unsafe { &*(user as *const Sink) };
    let b = unsafe { &mut *buffer };
    let n = b.size as usize / 2;
    if n > 0 {
        let data = unsafe { std::slice::from_raw_parts(b.data as *const i16, n) };
        sink.health.heard_at.store(sink.started.elapsed().as_millis() as u64, Ordering::Relaxed);
        if data.iter().any(|&s| s != 0) {
            sink.health.sound.store(true, Ordering::Relaxed);
        }
        if !sink.paused.load(Ordering::Relaxed) {
            let chunk: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
            let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt();
            LEVEL.store((rms * 8.0).min(1.0).to_bits(), Ordering::Relaxed);
            let _ = sink.tx.send(Cmd::Audio(chunk));
        } else {
            LEVEL.store(0, Ordering::Relaxed);
        }
    }
    unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) };
}

/// `name`: the chosen microphone; for now the system's default one is always taken.
pub fn start(tx: Sender<Cmd>, name: &str) -> Result<Mic, String> {
    #[cfg(feature = "uitest")]
    if true {
        let _ = name;
        return Ok(from_file(tx));
    }
    let _ = name;
    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let (stopping, pausing) = (stop.clone(), paused.clone());
    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    let started = Instant::now();
    let health = Arc::new(Health::default());
    let sink = Box::new(Sink { tx, paused: paused.clone(), health: health.clone(), started });
    let thread = std::thread::spawn(move || unsafe {
        let user = Box::into_raw(sink);
        let format = Format { rate: 16_000.0, id: 0x6C70_636D /* lpcm */, flags: 4 | 8 /* signed, packed */, bytes_per_packet: 2, frames_per_packet: 1, bytes_per_frame: 2, channels: 1, bits: 16, reserved: 0 };
        let mut queue: Queue = std::ptr::null_mut();
        let code = AudioQueueNewInput(&format, arrived, user.cast(), std::ptr::null(), std::ptr::null(), 0, &mut queue);
        if code != 0 {
            drop(Box::from_raw(user));
            let _ = ready_tx.send(Err(format!("Microphone is not available (error {code})")));
            return;
        }
        for _ in 0..BUFFERS {
            let mut buffer: *mut Buffer = std::ptr::null_mut();
            if AudioQueueAllocateBuffer(queue, (SAMPLES * 2) as u32, &mut buffer) == 0 {
                AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null());
            }
        }
        let code = AudioQueueStart(queue, std::ptr::null());
        if code != 0 {
            AudioQueueDispose(queue, 1);
            drop(Box::from_raw(user));
            let _ = ready_tx.send(Err(format!("Microphone is not available (error {code})")));
            return;
        }
        let _ = ready_tx.send(Ok(()));
        // after the stop, the last syllable is still on its way
        let mut since = None;
        loop {
            if stopping.load(Ordering::SeqCst) && (pausing.load(Ordering::Relaxed) || since.get_or_insert_with(Instant::now).elapsed().as_millis() >= 350) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        AudioQueueStop(queue, 1);
        AudioQueueDispose(queue, 1);
        drop(Box::from_raw(user));
    });
    ready_rx.recv_timeout(Duration::from_secs(4)).map_err(|_| {
        // it may still open later: then it closes again at once, and sends nothing
        paused.store(true, Ordering::SeqCst);
        stop.store(true, Ordering::SeqCst);
        crate::sys::trouble("the microphone did not open within 4 seconds");
        "The microphone is not answering. Try again, or pick another one in Settings.".to_string()
    })??;
    Ok(Mic { stop, paused, thread: Some(thread), started, health, _awake: Default::default() })
}

/// A test build never opens a microphone: it hears the file named in DG_HITS/mic.txt, then silence.
#[cfg(feature = "uitest")]
fn from_file(tx: Sender<Cmd>) -> Mic {
    let dir = std::path::PathBuf::from(std::env::var_os("DG_HITS").unwrap_or_default());
    let named = std::fs::read_to_string(dir.join("mic.txt")).unwrap_or_default();
    let audio = dictagram::wav::load(std::path::Path::new(named.trim())).unwrap_or_default();
    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let (stopping, pausing) = (stop.clone(), paused.clone());
    let started = Instant::now();
    let health = Arc::new(Health::default());
    let report = health.clone();
    let thread = std::thread::spawn(move || {
        let (mut at, mut since) = (0, None);
        for turn in 1u64.. {
            if stopping.load(Ordering::SeqCst) && (pausing.load(Ordering::Relaxed) || since.get_or_insert_with(Instant::now).elapsed().as_millis() >= 350) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50 * turn).saturating_sub(started.elapsed()));
            report.heard_at.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            if pausing.load(Ordering::Relaxed) {
                LEVEL.store(0, Ordering::Relaxed);
                continue;
            }
            let chunk: Vec<f32> = (at..at + SAMPLES).map(|i| audio.get(i).copied().unwrap_or(0.0)).collect();
            at += SAMPLES;
            let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / SAMPLES as f32).sqrt();
            if rms > 0.0 {
                report.sound.store(true, Ordering::Relaxed);
            }
            LEVEL.store((rms * 8.0).min(1.0).to_bits(), Ordering::Relaxed);
            let _ = tx.send(Cmd::Audio(chunk));
        }
    });
    Mic { stop, paused, thread: Some(thread), started, health, _awake: Default::default() }
}
