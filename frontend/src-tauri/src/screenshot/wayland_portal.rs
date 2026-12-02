//! Wayland meeting-window capture through the XDG ScreenCast portal and PipeWire.
//!
//! Native Wayland does not let applications enumerate or read other windows
//! directly. The portal therefore asks the user to choose the window once,
//! while PipeWire delivers frames only for that selected window. The session
//! is kept only while a recording needs screenshots and is explicitly released
//! afterward.
//!
//! Portions of the portal and PipeWire stream structure are adapted from the
//! MIT-licensed pinray project, Copyright (c) 2026 Rupam Golui (Agasta),
//! reduced here to single-window RGBA screenshot capture.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::context::ContextRc;
use pw::main_loop::MainLoopRc;
use pw::properties::properties;
use pw::spa::param::format::{MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::param::ParamType;
use pw::spa::pod::{Pod, Property, Value};
use pw::spa::utils::{Direction, Id, SpaTypes};
use pw::stream::{StreamFlags, StreamListener, StreamRc, StreamState};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value as ZValue};

use crate::error::{AppError, AppResult};
use crate::screenshot::CapturedFrame;

const PORTAL_WINDOW_SOURCE_TYPE: u32 = 2;
const PORTAL_CURSOR_HIDDEN: u32 = 1;
const PORTAL_PERSIST_WHILE_APP_RUNS: u32 = 1;
const FRAME_WAIT_TIMEOUT: Duration = Duration::from_secs(4);

pub fn is_wayland_session() -> bool {
    std::env::var_os("XDG_SESSION_TYPE")
        .and_then(|value| value.into_string().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn portal_error(error: impl std::fmt::Display) -> AppError {
    AppError::Capture(format!("Wayland window capture failed: {error}"))
}

#[derive(Default)]
struct SharedFrames {
    latest: Option<CapturedFrame>,
    error: Option<String>,
}

struct PortalCaptureSession {
    frames: Arc<Mutex<SharedFrames>>,
    control_tx: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<Result<(), String>>>,
    restore_token: Option<String>,
}

impl PortalCaptureSession {
    fn start(restore_token: Option<&str>) -> AppResult<Self> {
        let portal = PortalClient::new()?;
        let cast = portal.start_window_cast(restore_token)?;
        let (fd, streams, next_restore_token) = cast.into_parts();
        let stream = streams.into_iter().next().ok_or_else(|| {
            AppError::Capture("the system window picker did not return a capture stream".into())
        })?;

        let frames = Arc::new(Mutex::new(SharedFrames::default()));
        let worker_frames = Arc::clone(&frames);
        let (control_tx, control_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            // The portal D-Bus connection must stay alive while PipeWire uses
            // the remote file descriptor obtained from it.
            let _portal_keepalive = portal;
            let result =
                run_pipewire_loop(fd, stream.node_id, control_rx, Arc::clone(&worker_frames));
            if let Err(error) = result.as_ref() {
                if let Ok(mut frames) = worker_frames.lock() {
                    frames.error = Some(error.clone());
                }
            }
            result
        });

        Ok(Self {
            frames,
            control_tx,
            worker: Some(worker),
            restore_token: next_restore_token,
        })
    }

    fn latest_frame(&self) -> AppResult<CapturedFrame> {
        let frames = self
            .frames
            .lock()
            .map_err(|_| AppError::Capture("Wayland frame state lock failed".into()))?;
        if let Some(error) = frames.error.as_deref() {
            return Err(AppError::Capture(format!(
                "Wayland window capture stream failed: {error}"
            )));
        }
        frames.latest.clone().ok_or_else(|| {
            AppError::Capture("the selected meeting window has not produced a frame yet".into())
        })
    }
}

impl Drop for PortalCaptureSession {
    fn drop(&mut self) {
        let _ = self.control_tx.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub struct WaylandPortalCapture {
    session: Mutex<Option<PortalCaptureSession>>,
    restore_token: Mutex<Option<String>>,
    failure: Mutex<Option<String>>,
    generation: AtomicU64,
}

impl std::fmt::Debug for WaylandPortalCapture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("WaylandPortalCapture")
    }
}

impl Default for WaylandPortalCapture {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
            restore_token: Mutex::new(None),
            failure: Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }
}

impl WaylandPortalCapture {
    fn ensure_session(&self) -> AppResult<()> {
        {
            let guard = self
                .session
                .lock()
                .map_err(|_| AppError::Capture("Wayland capture session lock failed".into()))?;
            if guard.is_some() {
                return Ok(());
            }
        }

        // The portal picker can wait for user input. Do not hold the session
        // lock while it is open, otherwise stopping a recording would block
        // behind the picker.
        if let Some(message) = self.failure.lock().ok().and_then(|failure| failure.clone()) {
            return Err(AppError::Capture(message));
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let restore_token = self
            .restore_token
            .lock()
            .ok()
            .and_then(|token| token.clone());
        // zbus' blocking signal iterator cannot be cancelled while the picker
        // is open. Run portal setup on a short-lived worker and poll it here so
        // releasing capture can unblock the screenshot task promptly; if the
        // picker later closes, the unclaimed session is dropped with the send.
        let (setup_tx, setup_rx) = mpsc::channel();
        thread::spawn(move || {
            let result = PortalCaptureSession::start(restore_token.as_deref());
            let _ = setup_tx.send(result);
        });
        let session_result = loop {
            if generation != self.generation.load(Ordering::SeqCst) {
                return Err(AppError::Capture(
                    "Wayland window capture was released before the picker completed".into(),
                ));
            }
            match setup_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => break result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(AppError::Capture(
                        "Wayland portal setup stopped before the picker completed".into(),
                    ));
                }
            }
        };
        let session = match session_result {
            Ok(session) => session,
            Err(error) => {
                if error.to_string().contains("selection was cancelled") {
                    if let Ok(mut failure) = self.failure.lock() {
                        *failure = Some(error.to_string());
                    }
                }
                return Err(error);
            }
        };
        if generation != self.generation.load(Ordering::SeqCst) {
            return Err(AppError::Capture(
                "Wayland window capture was released before the picker completed".into(),
            ));
        }
        if let Some(token) = session.restore_token.clone() {
            if let Ok(mut stored) = self.restore_token.lock() {
                *stored = Some(token);
            }
        }

        let mut guard = self
            .session
            .lock()
            .map_err(|_| AppError::Capture("Wayland capture session lock failed".into()))?;
        if guard.is_none() {
            *guard = Some(session);
        }
        Ok(())
    }

    pub fn has_active_session(&self) -> bool {
        self.session
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    pub fn capture(&self) -> AppResult<CapturedFrame> {
        self.ensure_session()?;
        let deadline = Instant::now() + FRAME_WAIT_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(AppError::Capture(
                    "the selected meeting window did not produce a frame before the timeout".into(),
                ));
            }
            {
                let guard = self
                    .session
                    .lock()
                    .map_err(|_| AppError::Capture("Wayland capture session lock failed".into()))?;
                let Some(session) = guard.as_ref() else {
                    return Err(AppError::Capture(
                        "Wayland window capture was released before a frame arrived".into(),
                    ));
                };
                match session.latest_frame() {
                    Ok(frame) => return Ok(frame),
                    Err(error) => {
                        if !error.to_string().contains("has not produced a frame yet") {
                            return Err(error);
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn release(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.session.lock() {
            *guard = None;
        }
        if let Ok(mut failure) = self.failure.lock() {
            *failure = None;
        }
    }
}

struct ActiveScreenCast {
    fd: OwnedFd,
    streams: Vec<ScreenCastStream>,
    restore_token: Option<String>,
}

impl ActiveScreenCast {
    fn into_parts(self) -> (OwnedFd, Vec<ScreenCastStream>, Option<String>) {
        (self.fd, self.streams, self.restore_token)
    }
}

#[derive(Debug)]
struct ScreenCastStream {
    node_id: u32,
}

struct PortalClient {
    connection: Connection,
}

impl PortalClient {
    fn new() -> AppResult<Self> {
        let connection = Connection::session().map_err(portal_error)?;
        Ok(Self { connection })
    }

    fn start_window_cast(&self, restore_token: Option<&str>) -> AppResult<ActiveScreenCast> {
        let desktop = Proxy::new(
            &self.connection,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.ScreenCast",
        )
        .map_err(portal_error)?;

        let session = self.create_session(&desktop)?;
        self.select_sources(&desktop, &session, restore_token)?;
        let response = self.start(&desktop, &session)?;
        let fd = self.open_pipewire_remote(&desktop, &session)?;

        Ok(ActiveScreenCast {
            fd,
            streams: response
                .streams
                .unwrap_or_default()
                .into_iter()
                .map(|(node_id, _props)| ScreenCastStream { node_id })
                .collect(),
            restore_token: response.restore_token,
        })
    }

    fn create_session(&self, desktop: &Proxy<'_>) -> AppResult<OwnedObjectPath> {
        let handle_token = next_token();
        let request = self.request_proxy(&handle_token)?;
        let session_handle_token = next_token();
        let mut signal = request.receive_signal("Response").map_err(portal_error)?;

        let options = HashMap::from([
            ("handle_token", ZValue::from(handle_token.as_str())),
            (
                "session_handle_token",
                ZValue::from(session_handle_token.as_str()),
            ),
        ]);
        desktop
            .call_method("CreateSession", &(options))
            .map_err(portal_error)?;

        let response = wait_response(&mut signal)?;
        let session_handle = response.get("session_handle").ok_or_else(|| {
            AppError::Capture("portal response did not include a session handle".into())
        })?;
        // The portal specification documents this value as an object path, but
        // the response carries it as a string for backwards compatibility.
        let session_handle = String::try_from(session_handle.clone()).map_err(portal_error)?;
        OwnedObjectPath::try_from(session_handle).map_err(portal_error)
    }

    fn select_sources(
        &self,
        desktop: &Proxy<'_>,
        session: &OwnedObjectPath,
        restore_token: Option<&str>,
    ) -> AppResult<()> {
        let handle_token = next_token();
        let request = self.request_proxy(&handle_token)?;
        let mut signal = request.receive_signal("Response").map_err(portal_error)?;

        let mut options = HashMap::from([
            ("handle_token", ZValue::from(handle_token.as_str())),
            ("types", ZValue::from(PORTAL_WINDOW_SOURCE_TYPE)),
            ("multiple", ZValue::from(false)),
            ("cursor_mode", ZValue::from(PORTAL_CURSOR_HIDDEN)),
            ("persist_mode", ZValue::from(PORTAL_PERSIST_WHILE_APP_RUNS)),
        ]);
        if let Some(restore_token) = restore_token {
            options.insert("restore_token", ZValue::from(restore_token));
        }

        desktop
            .call_method("SelectSources", &(session, options))
            .map_err(portal_error)?;
        let _ = wait_response(&mut signal)?;
        Ok(())
    }

    fn start(&self, desktop: &Proxy<'_>, session: &OwnedObjectPath) -> AppResult<StartResponse> {
        let handle_token = next_token();
        let request = self.request_proxy(&handle_token)?;
        let mut signal = request.receive_signal("Response").map_err(portal_error)?;
        let options = HashMap::from([("handle_token", ZValue::from(handle_token.as_str()))]);

        desktop
            .call_method("Start", &(session, "", options))
            .map_err(portal_error)?;
        let response = wait_response(&mut signal)?;
        let streams = response
            .get("streams")
            .cloned()
            .map(parse_streams)
            .transpose()?;
        let restore_token = response
            .get("restore_token")
            .cloned()
            .map(String::try_from)
            .transpose()
            .map_err(portal_error)?;
        Ok(StartResponse {
            streams,
            restore_token,
        })
    }

    fn open_pipewire_remote(
        &self,
        desktop: &Proxy<'_>,
        session: &OwnedObjectPath,
    ) -> AppResult<OwnedFd> {
        let options: HashMap<&str, ZValue<'_>> = HashMap::new();
        let fd: ZbusOwnedFd = desktop
            .call("OpenPipeWireRemote", &(session, options))
            .map_err(portal_error)?;
        Ok(fd.into())
    }

    fn request_proxy(&self, handle_token: &str) -> AppResult<Proxy<'_>> {
        let unique_identifier = self
            .connection
            .unique_name()
            .ok_or_else(|| AppError::Capture("missing D-Bus unique name".into()))?
            .trim_start_matches(':')
            .replace('.', "_");
        let path =
            format!("/org/freedesktop/portal/desktop/request/{unique_identifier}/{handle_token}");
        Proxy::new(
            &self.connection,
            "org.freedesktop.portal.Desktop",
            path,
            "org.freedesktop.portal.Request",
        )
        .map_err(portal_error)
    }
}

struct StartResponse {
    streams: Option<Vec<(u32, HashMap<String, OwnedValue>)>>,
    restore_token: Option<String>,
}

fn wait_response(
    signal: &mut zbus::blocking::proxy::SignalIterator<'_>,
) -> AppResult<HashMap<String, OwnedValue>> {
    let message = signal
        .next()
        .ok_or_else(|| AppError::Capture("portal response signal missing".into()))?;
    let (code, body): (u32, HashMap<String, OwnedValue>) =
        message.body().deserialize().map_err(portal_error)?;
    match code {
        0 => Ok(body),
        1 => Err(AppError::Capture(
            "meeting window selection was cancelled, so no screenshot was captured".into(),
        )),
        other => Err(AppError::Capture(format!(
            "portal window capture failed with response code {other}"
        ))),
    }
}

fn parse_streams(value: OwnedValue) -> AppResult<Vec<(u32, HashMap<String, OwnedValue>)>> {
    Vec::<(u32, HashMap<String, OwnedValue>)>::try_from(value).map_err(portal_error)
}

fn next_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!("usememo_{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[derive(Default)]
struct PipewireUserData {
    video_format: VideoInfoRaw,
}

fn run_pipewire_loop(
    fd: OwnedFd,
    node_id: u32,
    control_rx: mpsc::Receiver<()>,
    frames: Arc<Mutex<SharedFrames>>,
) -> Result<(), String> {
    pw::init();
    let main_loop = MainLoopRc::new(None).map_err(|error| error.to_string())?;
    let context = ContextRc::new(&main_loop, None).map_err(|error| error.to_string())?;
    let core = context
        .connect_fd_rc(fd, None)
        .map_err(|error| error.to_string())?;

    let error_frames = Arc::clone(&frames);
    let _core_listener = core
        .clone()
        .add_listener_local()
        .error(move |id, seq, res, message| {
            if let Ok(mut frames) = error_frames.lock() {
                frames.error = Some(format!(
                    "PipeWire core error id={id} seq={seq} res={res}: {message}"
                ));
            }
        })
        .register();

    let stream_properties = properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = StreamRc::new(core, "usememo-wayland-window", stream_properties)
        .map_err(|error| error.to_string())?;

    let listener = stream
        .add_local_listener_with_user_data(PipewireUserData::default())
        .state_changed({
            let frames = Arc::clone(&frames);
            move |_, _, _, new| {
                if let Ok(mut frames) = frames.lock() {
                    if let StreamState::Error(message) = new {
                        frames.error = Some(format!("PipeWire stream error: {message}"));
                    } else if !matches!(new, StreamState::Streaming) {
                        // A paused or disconnected producer must not keep extending the
                        // last visible window image as if sharing were still active.
                        frames.latest = None;
                    }
                }
            }
        })
        .param_changed(|_, user_data, id, param| {
            let Some(param) = param else { return };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = pw::spa::param::format_utils::parse_format(param)
            else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            if let Err(error) = user_data.video_format.parse(param) {
                tracing::warn!(error = %error, "could not parse PipeWire video format");
            }
        })
        .process({
            let frames = Arc::clone(&frames);
            move |stream, user_data| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let datas = buffer.datas_mut();
                if datas.is_empty() {
                    return;
                }
                let data = &mut datas[0];
                let chunk = data.chunk();
                let stride = chunk.stride();
                let offset = chunk.offset() as usize;
                let chunk_size = chunk.size() as usize;
                let Some(raw) = data.data() else {
                    return;
                };
                if offset
                    .checked_add(chunk_size)
                    .is_none_or(|end| end > raw.len())
                {
                    return;
                }
                let size = user_data.video_format.size();
                let raw = &raw[offset..offset + chunk_size];
                let Some(rgba) = normalize_frame_rgba(
                    user_data.video_format.format(),
                    raw,
                    size.width,
                    size.height,
                    stride,
                ) else {
                    return;
                };
                if let Ok(frame) = CapturedFrame::new(size.width, size.height, rgba) {
                    if let Ok(mut frames) = frames.lock() {
                        frames.latest = Some(frame);
                        frames.error = None;
                    }
                }
            }
        })
        .register()
        .map_err(|error| error.to_string())?;
    let _listener: StreamListener<PipewireUserData> = listener;

    let format_bytes = build_stream_params()?;
    let metas_obj = pw::spa::pod::object!(
        SpaTypes::ObjectParamMeta,
        ParamType::Meta,
        Property::new(
            pw::spa::sys::SPA_PARAM_META_type,
            Value::Id(Id(pw::spa::sys::SPA_META_Header))
        ),
        Property::new(
            pw::spa::sys::SPA_PARAM_META_size,
            Value::Int(size_of::<pw::spa::sys::spa_meta_header>() as i32)
        ),
    );
    let metas_bytes = pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(metas_obj),
    )
    .map_err(|error| error.to_string())?
    .0
    .into_inner();
    let mut params = Pod::from_bytes(&format_bytes)
        .into_iter()
        .chain(Pod::from_bytes(&metas_bytes))
        .collect::<Vec<_>>();
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(|error| error.to_string())?;

    let pw_loop = main_loop.loop_();
    loop {
        if control_rx.try_recv().is_ok() {
            break;
        }
        let status = pw_loop.iterate(pw::loop_::Timeout::Finite(Duration::from_millis(20)));
        if status < 0 {
            return Err(format!("PipeWire event loop failed with status {status}"));
        }
    }
    Ok(())
}

fn build_stream_params() -> Result<Vec<u8>, String> {
    use pw::spa::param::format::FormatProperties;

    let format = pw::spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pw::spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pw::spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pw::spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRA,
            VideoFormat::BGRx,
            VideoFormat::RGBA,
            VideoFormat::RGBx,
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            pw::spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            pw::spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            pw::spa::utils::Rectangle {
                width: 7680,
                height: 4320
            }
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            pw::spa::utils::Fraction { num: 0, denom: 1 },
            pw::spa::utils::Fraction { num: 0, denom: 1 },
            pw::spa::utils::Fraction { num: 30, denom: 1 }
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            pw::spa::utils::Fraction { num: 30, denom: 1 },
            pw::spa::utils::Fraction { num: 1, denom: 1 },
            pw::spa::utils::Fraction { num: 30, denom: 1 }
        ),
    );

    pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(format),
    )
    .map_err(|error| error.to_string())
    .map(|serialized| serialized.0.into_inner())
}

fn normalize_frame_rgba(
    source_format: VideoFormat,
    raw: &[u8],
    width: u32,
    height: u32,
    stride: i32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || stride <= 0 {
        return None;
    }
    let width = width as usize;
    let height = height as usize;
    let row_bytes = width.checked_mul(4)?;
    let stride = stride as usize;
    if stride < row_bytes || raw.len() < stride.checked_mul(height.saturating_sub(1))? + row_bytes {
        return None;
    }

    let channels_swapped = matches!(source_format, VideoFormat::BGRA | VideoFormat::BGRx);
    let mut rgba = Vec::with_capacity(row_bytes * height);
    for y in 0..height {
        let start = y * stride;
        let row = &raw[start..start + row_bytes];
        rgba.extend_from_slice(row);
    }
    if channels_swapped {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    if matches!(source_format, VideoFormat::BGRx | VideoFormat::RGBx) {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_rows_are_swizzled_and_tightly_packed() {
        let raw = [1, 2, 3, 255, 4, 5, 6, 255, 9, 9, 9, 9];
        let rgba = normalize_frame_rgba(VideoFormat::BGRA, &raw, 2, 1, 12).unwrap();
        assert_eq!(rgba, vec![3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn rgbx_alpha_is_forced_opaque() {
        let raw = [1, 2, 3, 0];
        let rgba = normalize_frame_rgba(VideoFormat::RGBx, &raw, 1, 1, 4).unwrap();
        assert_eq!(rgba, vec![1, 2, 3, 255]);
    }

    #[test]
    fn invalid_or_short_frames_are_rejected() {
        assert!(normalize_frame_rgba(VideoFormat::BGRA, &[1], 10, 10, 40).is_none());
        assert!(normalize_frame_rgba(VideoFormat::BGRA, &[1, 2, 3, 4], 1, 1, 0).is_none());
    }
}
