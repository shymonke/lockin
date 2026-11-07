//! Webcam capture through Media Foundation's asynchronous source reader. Picks a native mode near
//! 1080p (see `mode_rank`) and lets MF convert it to RGB32.

use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows_core::{implement, ComObject, Ref, Result, HRESULT, PWSTR};

struct ReadResult {
    status: HRESULT,
    flags: u32,
    sample: Option<IMFSample>,
}

/// Media Foundation invokes this on one of its own work-queue threads. The bounded channel holds
/// at most the one outstanding read, and moving an `IMFSample` only AddRefs its buffer: pixels are
/// still copied exactly once, into `Frame`.
#[implement(IMFSourceReaderCallback)]
struct SourceReaderCallback {
    tx: SyncSender<ReadResult>,
}

impl IMFSourceReaderCallback_Impl for SourceReaderCallback_Impl {
    fn OnReadSample(&self, status: HRESULT, _stream: u32, flags: u32, _timestamp: i64, sample: Ref<IMFSample>) -> Result<()> {
        // There is one request at a time, so this should fit. Never hold an MF work-queue thread
        // if a timed-out Camera has already dropped its receiver.
        let _ = self.tx.try_send(ReadResult { status, flags, sample: sample.cloned() });
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> Result<()> {
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, _event: Ref<IMFMediaEvent>) -> Result<()> {
        Ok(())
    }
}

pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Top-down BGRA rows, `width * 4` bytes each.
    pub bgra: Vec<u8>,
}

pub struct Camera {
    /// First field, so it is shut down before the reader is released: releasing the reader alone
    /// leaves the device (and its privacy light) running.
    _source: ShutdownOnDrop<IMFMediaSource>,
    reader: IMFSourceReader,
    reads: Receiver<ReadResult>,
    width: u32,
    height: u32,
    stride: i32,
}

/// Something that holds a device until shut down.
trait Shutdown {
    fn shutdown(&self);
}

impl Shutdown for IMFMediaSource {
    fn shutdown(&self) {
        // SAFETY: the source is live; Shutdown is the documented way to release the device.
        let _ = unsafe { self.Shutdown() };
    }
}

/// Owns an activated source from the moment it is activated: if setting up the reader fails
/// part way, the device is still shut down. Moved into `Camera` on success, so it shuts down
/// exactly once either way.
struct ShutdownOnDrop<S: Shutdown>(S);

impl<S: Shutdown> Drop for ShutdownOnDrop<S> {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

/// A connected camera: `id` is its Media Foundation symbolic link, stable across replugging and
/// device order changes and distinct for two cameras of the same model; `name` is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

/// The device listed under `id`, never another one: opening a different camera than the one
/// selected would judge the user against the wrong camera's calibration.
fn selected<'a, T>(devs: &'a [(String, T)], id: &str) -> Result<&'a T> {
    let found = if id.is_empty() { None } else { devs.iter().find(|(d, _)| d == id) };
    found.map(|(_, dev)| dev).ok_or_else(|| {
        let msg = match devs.len() {
            0 => "no camera is connected".to_string(),
            _ if id.is_empty() => "no camera is selected; pick one in Settings".to_string(),
            n => format!("the selected camera is not connected; {n} other camera(s) found, pick one in Settings"),
        };
        windows::core::Error::new(MF_E_NOT_FOUND, msg)
    })
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn receive_before<T>(rx: &Receiver<T>, deadline: Option<Instant>) -> std::result::Result<T, RecvTimeoutError> {
    match deadline {
        Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
    }
}

pub fn startup() -> Result<()> {
    // SAFETY: plain MF initialisation; balanced by process exit.
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
}

/// Every video capture device with its symbolic link; one without a link can't be told apart
/// from the others, so it is left out rather than ever opened in another's place.
fn devices() -> Result<Vec<(String, IMFActivate)>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut raw, &mut count)?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = (*raw.add(i)).take() {
                if let Some(id) = string_attr(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).filter(|id| !id.is_empty()) {
                    out.push((id, a));
                }
            }
        }
        if !raw.is_null() {
            CoTaskMemFree(Some(raw as *const _));
        }
        Ok(out)
    }
}

fn string_attr(a: &IMFActivate, key: &windows_core::GUID) -> Option<String> {
    let mut s = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: on success MF allocates `s`, freed here once copied.
    unsafe {
        a.GetAllocatedString(key, &mut s, &mut len).ok()?;
        let out = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        out
    }
}

pub fn list() -> Vec<DeviceInfo> {
    let Ok(devs) = devices() else { return Vec::new() };
    devs.into_iter()
        .map(|(id, d)| DeviceInfo { name: string_attr(&d, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Camera".into()), id })
        .collect()
}

fn frame_size(t: &IMFMediaType) -> Option<(u32, u32)> {
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    Some(((v >> 32) as u32, v as u32))
}

/// Frames per second, `None` when the mode doesn't say.
fn frame_rate(t: &IMFMediaType) -> Option<f32> {
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_RATE) }.ok()?;
    let (num, den) = ((v >> 32) as u32, v as u32);
    (den > 0).then(|| num as f32 / den as f32)
}

/// Preferred widths: 720p to 1080p. Far from the camera the face crop is fewer than 256 camera
/// pixels across and gets enlarged for the mesh, so more pixels are real iris detail; past 1080p
/// (4K webcams, phones, DSLR capture) MF's RGB32 conversion and the per-frame copy grow 4x for a
/// face that already fills the mesh input at any normal desk distance.
const GOOD_WIDTH: std::ops::RangeInclusive<u32> = 1280..=1920;
/// Below this L2 can't make out phones and the iris is a guess at desk distance.
const MIN_WIDTH: u32 = 640;
/// Slower modes (some 4K and DSLR modes run at 5-10 fps) make the preview and quick re-checks lag.
const MIN_FPS: f32 = 14.5;

/// Higher is better. Order: frame rate at least `MIN_FPS`, then width in `GOOD_WIDTH` (largest
/// wins), then wider (smallest wins: costly, but only a 4K-only or 640-and-4K camera gets here),
/// then `MIN_WIDTH` up (largest wins), then smaller; ties go to the frame rate nearest 30 (60 fps
/// doubles conversion work).
fn mode_rank(w: u32, h: u32, fps: Option<f32>) -> (bool, u8, i64, i32) {
    let area = w as i64 * h as i64;
    let (tier, size) = if GOOD_WIDTH.contains(&w) {
        (3, area)
    } else if w > *GOOD_WIDTH.end() {
        (2, -area)
    } else if w >= MIN_WIDTH {
        (1, area)
    } else {
        (0, area)
    };
    let fps = fps.unwrap_or(30.0);
    (fps >= MIN_FPS, tier, size, -((fps - 30.0).abs() * 10.0) as i32)
}

impl Camera {
    /// The camera listed under `id` (`DeviceInfo::id`); fails when it isn't connected.
    pub fn open(id: &str) -> Result<Camera> {
        let devs = devices()?;
        let dev = selected(&devs, id)?;
        unsafe {
            let source = ShutdownOnDrop(dev.ActivateObject::<IMFMediaSource>()?);
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            // Hand over each frame as soon as it is decoded rather than buffering for smooth playback.
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let (tx, reads) = sync_channel(1);
            // The reader holds its own reference to the callback for as long as it lives.
            let callback: IMFSourceReaderCallback = ComObject::new(SourceReaderCallback { tx }).into_interface();
            attrs.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source.0, &attrs)?;

            let mut best: Option<((bool, u8, i64, i32), IMFMediaType)> = None;
            let mut i = 0;
            while let Ok(t) = reader.GetNativeMediaType(STREAM, i) {
                i += 1;
                if let Some((w, h)) = frame_size(&t) {
                    let rank = mode_rank(w, h, frame_rate(&t));
                    if best.as_ref().map_or(true, |(r, _)| rank > *r) {
                        best = Some((rank, t));
                    }
                }
            }
            if let Some((_, t)) = best {
                // On failure the device keeps its default mode; the size actually delivered is
                // read back below either way.
                if let Err(e) = reader.SetCurrentMediaType(STREAM, None, &t) {
                    eprintln!("camera: native mode {:?} refused: {e}", frame_size(&t));
                }
            }

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(STREAM, None, &out)?;
            let cur = reader.GetCurrentMediaType(STREAM)?;
            let (width, height) = frame_size(&cur).unwrap_or((640, 480));
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(width as i32 * 4);
            Ok(Camera { _source: source, reader, reads, width, height, stride })
        }
    }

    fn read_sample(&mut self, deadline: Option<Instant>) -> Result<std::result::Result<Option<IMFSample>, RecvTimeoutError>> {
        // In async mode all output pointers must be null. Completion arrives at the callback.
        unsafe { self.reader.ReadSample(STREAM, 0, None, None, None, None)? };
        let read = match receive_before(&self.reads, deadline) {
            Ok(read) => read,
            Err(RecvTimeoutError::Timeout) => return Ok(Err(RecvTimeoutError::Timeout)),
            Err(RecvTimeoutError::Disconnected) => return Err(windows::core::Error::from(MF_E_SHUTDOWN)),
        };
        read.status.ok()?;
        if read.flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Err(windows::core::Error::from(MF_E_END_OF_STREAM));
        }
        Ok(Ok(read.sample))
    }

    /// Grab the freshest frame into `frame` (reuses its buffer).
    pub fn grab(&mut self, frame: &mut Frame) -> Result<()> {
        self.grab_until(frame, None).map(drop)
    }

    /// `grab`, but returns `Ok(false)` when no sample arrives by `deadline`. The caller must then
    /// discard this Camera: it has one outstanding read which may never complete.
    pub fn grab_until(&mut self, frame: &mut Frame, deadline: Option<Instant>) -> Result<bool> {
        // The reader keeps the last few frames (about three) queued between reads, so the first
        // reads return at once with frames up to ~100 ms old. Read on until one has to wait for
        // the camera: that frame was just captured.
        const FRESH_WAIT: Duration = Duration::from_millis(12);
        let mut sample = None;
        for _ in 0..6 {
            let t = Instant::now();
            for _ in 0..30 {
                match self.read_sample(deadline)? {
                    Ok(Some(s)) => {
                        sample = Some(s);
                        break;
                    }
                    Ok(None) => {}
                    Err(RecvTimeoutError::Timeout) => return Ok(false),
                    Err(RecvTimeoutError::Disconnected) => unreachable!(),
                }
            }
            if t.elapsed() >= FRESH_WAIT {
                break;
            }
        }
        let sample = sample.ok_or_else(|| windows::core::Error::from(MF_E_NO_SAMPLE_TIMESTAMP))?;
        unsafe {
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut len))?;
            let (w, h) = (self.width as usize, self.height as usize);
            let row = w * 4;
            frame.width = w;
            frame.height = h;
            frame.bgra.resize(row * h, 0);
            let src = std::slice::from_raw_parts(ptr, len as usize);
            let pitch = self.stride.unsigned_abs() as usize;
            for y in 0..h {
                // Negative stride = bottom-up rows.
                let sy = if self.stride < 0 { h - 1 - y } else { y };
                let start = sy * pitch;
                if start + row <= src.len() {
                    frame.bgra[y * row..(y + 1) * row].copy_from_slice(&src[start..start + row]);
                }
            }
            buf.Unlock()?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{mode_rank, selected, Shutdown, ShutdownOnDrop};
    use std::cell::Cell;

    fn pick(modes: &[(u32, u32, f32)]) -> (u32, u32, f32) {
        *modes.iter().max_by_key(|&&(w, h, fps)| mode_rank(w, h, Some(fps))).unwrap()
    }

    #[test]
    fn picks_1080p_over_smaller_and_4k_but_never_a_slow_mode() {
        // A 4K webcam or phone: 1080p, at 30 rather than 60 fps.
        let full = [(640, 480, 30.0), (1280, 720, 30.0), (1920, 1080, 60.0), (1920, 1080, 30.0), (3840, 2160, 30.0)];
        assert_eq!(pick(&full), (1920, 1080, 30.0));
        // Only VGA and 4K: the eyes need the pixels more than the CPU needs the savings.
        assert_eq!(pick(&[(640, 480, 30.0), (3840, 2160, 30.0)]), (3840, 2160, 30.0));
        // A DSLR utility's 1080p at 5 fps loses to 720p30; a lone slow mode still beats nothing.
        assert_eq!(pick(&[(1920, 1080, 5.0), (1280, 720, 30.0)]), (1280, 720, 30.0));
        assert_eq!(pick(&[(1024, 768, 12.0)]), (1024, 768, 12.0));
        // Old webcams: the largest of what there is.
        assert_eq!(pick(&[(320, 240, 30.0), (640, 480, 30.0), (1024, 576, 30.0)]), (1024, 576, 30.0));
    }

    #[test]
    fn an_unplugged_selection_fails_instead_of_opening_another_camera() {
        let link = |s: &str| s.to_string();
        // Two cameras of one model: told apart by their links, whatever their order.
        let devs = [(link("usb#a"), "Webcam"), (link("usb#b"), "Webcam")];
        assert_eq!(*selected(&devs, "usb#b").unwrap(), "Webcam");
        assert!(std::ptr::eq(selected(&devs, "usb#b").unwrap(), &devs[1].1));
        let reordered = [(link("usb#b"), "B"), (link("usb#a"), "A")];
        assert_eq!(*selected(&reordered, "usb#a").unwrap(), "A");
        // The selected one unplugged: the camera now first in line is not opened instead.
        let e = selected(&[(link("laptop"), "Integrated")], "usb#a").unwrap_err();
        assert_eq!(e.code(), windows::Win32::Media::MediaFoundation::MF_E_NOT_FOUND);
        assert!(e.message().contains("not connected"), "{}", e.message());
        assert!(selected(&[(link("laptop"), "Integrated")], "").is_err(), "nothing selected opens nothing");
        assert!(selected::<&str>(&[], "usb#a").is_err());
    }

    struct Device<'a>(&'a Cell<u32>);

    impl Shutdown for Device<'_> {
        fn shutdown(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// `Camera::open`'s shape: activate, then fallible setup, then hand the source over.
    fn open<'a>(shutdowns: &'a Cell<u32>, setup_fails: bool) -> Result<ShutdownOnDrop<Device<'a>>, ()> {
        let source = ShutdownOnDrop(Device(shutdowns));
        if setup_fails {
            return Err(());
        }
        Ok(source)
    }

    #[test]
    fn an_activated_source_is_shut_down_exactly_once_whether_setup_fails_or_not() {
        let shutdowns = Cell::new(0);
        assert!(open(&shutdowns, true).is_err());
        assert_eq!(shutdowns.get(), 1, "failed setup releases the device");
        let shutdowns = Cell::new(0);
        let camera = open(&shutdowns, false).unwrap();
        assert_eq!(shutdowns.get(), 0, "an open camera keeps it");
        drop(camera);
        assert_eq!(shutdowns.get(), 1, "closing releases it once");
    }
}
