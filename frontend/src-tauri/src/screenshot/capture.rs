//! Platform screenshot backends with display/window targeting and HUD exclusion.
//!
//! On macOS, screenshots are captured directly in-memory via CoreGraphics
//! (`native/macos_capture.m`) with zero `/tmp` files, automatic HUD exclusion,
//! optional window/display pinning, and hardware-accelerated 1920px max-width
//! downscaling before WebP encoding.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::screenshot::dhash::dhash_rgba;

pub const MAX_SCREENSHOT_WIDTH: u32 = 1_920;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CaptureTarget {
    #[default]
    Auto,
    Display {
        id: u32,
    },
    Window {
        id: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualCaptureTarget {
    pub kind: String,
    pub id: u32,
    pub title: String,
    pub app_name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl CapturedFrame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> AppResult<Self> {
        let expected = width as usize * height as usize * 4;
        if width == 0 || height == 0 || rgba.len() != expected {
            return Err(AppError::Capture(format!(
                "invalid frame buffer: {width}x{height}, {} bytes",
                rgba.len()
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn dhash(&self) -> AppResult<u64> {
        dhash_rgba(&self.rgba, self.width, self.height)
    }
}

pub trait ScreenCapture: Send + Sync {
    fn capture(&self) -> AppResult<CapturedFrame>;

    fn end_capture_session(&self) {}

    fn is_supported(&self) -> bool {
        true
    }

    fn set_target(&self, _target: CaptureTarget) {}

    fn target(&self) -> CaptureTarget {
        CaptureTarget::Auto
    }

    fn list_targets(&self) -> AppResult<Vec<VisualCaptureTarget>> {
        Ok(Vec::new())
    }
}

fn normalized(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn is_self_target(target: &VisualCaptureTarget) -> bool {
    let app = normalized(&target.app_name);
    let title = normalized(&target.title);
    app.contains("usememo")
        || app.contains("use-memo")
        || app.contains("use memo")
        || matches!(title.trim(), "usememo" | "use-memo" | "use memo")
}

fn is_browser_app(app_name: &str) -> bool {
    let app = normalized(app_name);
    [
        "chrome", "chromium", "edge", "firefox", "brave", "arc", "safari", "opera", "vivaldi",
    ]
    .iter()
    .any(|browser| app.contains(browser))
}

fn meeting_window_score(target: &VisualCaptureTarget) -> u32 {
    if target.kind != "window" || is_self_target(target) {
        return 0;
    }
    let app = normalized(&target.app_name);
    let title = normalized(&target.title);
    let specific_title = [
        "google meet",
        "meet.google",
        "microsoft teams",
        "teams meeting",
        "zoom meeting",
        "zoom.us",
        "whatsapp call",
        "whatsapp web",
        "slack huddle",
        "discord call",
        "cisco webex",
        "webex meeting",
        "gotomeeting",
        "bluejeans",
        "facetime",
    ]
    .iter()
    .any(|needle| title.contains(needle));
    let owner_prefixed_meet = format!("{} - meet - ", app.trim());
    let meet_prefixed = title.starts_with("meet - ") || title.starts_with(&owner_prefixed_meet);
    if specific_title || meet_prefixed {
        return 100;
    }
    if is_browser_app(&app) {
        let exact_meeting_title = matches!(
            title.trim(),
            "meet" | "microsoft teams" | "teams" | "zoom" | "whatsapp" | "slack" | "discord"
        );
        return if exact_meeting_title { 70 } else { 0 };
    }
    let native_app = [
        "microsoft teams",
        "teams",
        "zoom",
        "webex",
        "gotomeeting",
        "bluejeans",
        "facetime",
        "skype",
    ]
    .iter()
    .any(|needle| app.contains(needle));
    if native_app {
        80
    } else {
        0
    }
}

fn choose_automatic_meeting_window(targets: &[VisualCaptureTarget]) -> Option<u32> {
    targets
        .iter()
        .filter_map(|target| {
            let score = meeting_window_score(target);
            (score > 0).then(|| {
                (
                    score,
                    u64::from(target.width) * u64::from(target.height),
                    target.id,
                )
            })
        })
        .max_by_key(|(score, area, _)| (*score, *area))
        .map(|(_, _, id)| id)
}

fn automatic_target(targets: &[VisualCaptureTarget]) -> AppResult<CaptureTarget> {
    choose_automatic_meeting_window(targets)
        .map(|id| CaptureTarget::Window { id })
        .ok_or_else(|| {
            AppError::Capture(
                "could not confidently identify the meeting window, so no screenshot was captured; choose the meeting window explicitly before recording".into(),
            )
        })
}

fn filter_capture_targets(mut targets: Vec<VisualCaptureTarget>) -> Vec<VisualCaptureTarget> {
    targets.retain(|target| !is_self_target(target));
    targets
}

/// Native platform screen/window capture.
#[derive(Debug, Default)]
pub struct SystemScreenCapture {
    target: RwLock<CaptureTarget>,
    #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
    wayland_portal: crate::screenshot::wayland_portal::WaylandPortalCapture,
}

impl SystemScreenCapture {
    pub fn new() -> Self {
        Self {
            target: RwLock::new(CaptureTarget::Auto),
            #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
            wayland_portal: crate::screenshot::wayland_portal::WaylandPortalCapture::default(),
        }
    }
}

impl ScreenCapture for SystemScreenCapture {
    fn is_supported(&self) -> bool {
        cfg!(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ))
    }

    fn capture(&self) -> AppResult<CapturedFrame> {
        let current = self
            .target
            .read()
            .map(|guard| *guard)
            .unwrap_or(CaptureTarget::Auto);
        #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
        if matches!(current, CaptureTarget::Auto)
            && crate::screenshot::wayland_portal::is_wayland_session()
            && self.wayland_portal.has_active_session()
        {
            return self.wayland_portal.capture();
        }

        let effective = if matches!(current, CaptureTarget::Auto) {
            match self
                .list_targets()
                .and_then(|targets| automatic_target(&targets))
            {
                Ok(target) => target,
                Err(error) => {
                    #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
                    {
                        if crate::screenshot::wayland_portal::is_wayland_session() {
                            return self.wayland_portal.capture();
                        }
                    }
                    return Err(error);
                }
            }
        } else {
            current
        };
        #[cfg(target_os = "macos")]
        {
            macos_ffi::capture_target(effective)
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            xcap_backend::capture_target(effective)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = effective;
            Err(AppError::Capture(
                "system screenshot backend is not implemented on this platform".into(),
            ))
        }
    }

    fn set_target(&self, target: CaptureTarget) {
        #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
        if !matches!(target, CaptureTarget::Auto) {
            self.wayland_portal.release();
        }
        if let Ok(mut guard) = self.target.write() {
            *guard = target;
        }
    }

    fn end_capture_session(&self) {
        #[cfg(all(target_os = "linux", feature = "wayland-portal"))]
        self.wayland_portal.release();
    }

    fn target(&self) -> CaptureTarget {
        self.target
            .read()
            .map(|guard| *guard)
            .unwrap_or(CaptureTarget::Auto)
    }

    fn list_targets(&self) -> AppResult<Vec<VisualCaptureTarget>> {
        #[cfg(target_os = "macos")]
        {
            macos_ffi::list_targets().map(filter_capture_targets)
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            xcap_backend::list_targets().map(filter_capture_targets)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            Ok(Vec::new())
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_ffi {
    use std::ffi::CStr;
    use std::os::raw::c_char;

    use super::*;

    unsafe extern "C" {
        fn memo_macos_list_capture_targets(
            out_json: *mut *mut c_char,
            out_error: *mut *mut c_char,
        ) -> i32;

        fn memo_macos_capture_target_rgba(
            target_kind: i32,
            target_id: u32,
            max_width: u32,
            out_rgba: *mut *mut u8,
            out_width: *mut u32,
            out_height: *mut u32,
            out_error: *mut *mut c_char,
        ) -> i32;

        fn memo_macos_free_buffer(ptr: *mut u8);
        fn memo_macos_free_string(ptr: *mut c_char);
    }

    pub fn list_targets() -> AppResult<Vec<VisualCaptureTarget>> {
        let mut out_json: *mut c_char = std::ptr::null_mut();
        let mut out_error: *mut c_char = std::ptr::null_mut();

        let rc = unsafe { memo_macos_list_capture_targets(&mut out_json, &mut out_error) };
        let json_str = if !out_json.is_null() {
            let s = unsafe { CStr::from_ptr(out_json).to_string_lossy().into_owned() };
            unsafe { memo_macos_free_string(out_json) };
            Some(s)
        } else {
            None
        };
        let err_str = if !out_error.is_null() {
            let s = unsafe { CStr::from_ptr(out_error).to_string_lossy().into_owned() };
            unsafe { memo_macos_free_string(out_error) };
            Some(s)
        } else {
            None
        };

        if rc != 0 {
            return Err(AppError::Capture(err_str.unwrap_or_else(|| {
                "could not enumerate macOS capture targets".into()
            })));
        }

        let parsed: Vec<VisualCaptureTarget> =
            serde_json::from_str(json_str.as_deref().unwrap_or("[]"))
                .map_err(|e| AppError::Capture(format!("invalid capture target JSON: {e}")))?;
        Ok(parsed)
    }

    pub fn capture_target(target: CaptureTarget) -> AppResult<CapturedFrame> {
        let (kind_code, target_id) = match target {
            CaptureTarget::Auto => (0i32, 0u32),
            CaptureTarget::Display { id } => (1i32, id),
            CaptureTarget::Window { id } => (2i32, id),
        };

        let mut out_rgba: *mut u8 = std::ptr::null_mut();
        let mut out_width: u32 = 0;
        let mut out_height: u32 = 0;
        let mut out_error: *mut c_char = std::ptr::null_mut();

        let rc = unsafe {
            memo_macos_capture_target_rgba(
                kind_code,
                target_id,
                MAX_SCREENSHOT_WIDTH,
                &mut out_rgba,
                &mut out_width,
                &mut out_height,
                &mut out_error,
            )
        };

        let err_str = if !out_error.is_null() {
            let s = unsafe { CStr::from_ptr(out_error).to_string_lossy().into_owned() };
            unsafe { memo_macos_free_string(out_error) };
            Some(s)
        } else {
            None
        };

        if rc != 0 || out_rgba.is_null() || out_width == 0 || out_height == 0 {
            if !out_rgba.is_null() {
                unsafe { memo_macos_free_buffer(out_rgba) };
            }
            // Never recover by widening the capture to the whole screen. A
            // missing or closed window must produce no screenshot instead.
            return Err(AppError::Capture(err_str.unwrap_or_else(|| {
                "screen capture failed; grant Screen Recording permission in System Settings".into()
            })));
        }

        let len = out_width as usize * out_height as usize * 4;
        let rgba = unsafe { std::slice::from_raw_parts(out_rgba, len).to_vec() };
        unsafe { memo_macos_free_buffer(out_rgba) };
        CapturedFrame::new(out_width, out_height, rgba)
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod xcap_backend {
    use xcap::{Monitor, Window};

    use super::*;

    fn capture_error(error: impl std::fmt::Display) -> AppError {
        AppError::Capture(format!("screen capture failed: {error}"))
    }

    fn frame_from_image(image: xcap::image::RgbaImage) -> AppResult<CapturedFrame> {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return Err(AppError::Capture(
                "captured frame has zero dimensions".into(),
            ));
        }
        let frame = if width > MAX_SCREENSHOT_WIDTH {
            let scaled_height = ((u64::from(height) * u64::from(MAX_SCREENSHOT_WIDTH))
                / u64::from(width))
            .max(1) as u32;
            xcap::image::imageops::resize(
                &image,
                MAX_SCREENSHOT_WIDTH,
                scaled_height,
                xcap::image::imageops::FilterType::Triangle,
            )
        } else {
            image
        };
        let (width, height) = frame.dimensions();
        CapturedFrame::new(width, height, frame.as_raw().to_vec())
    }

    pub fn list_targets() -> AppResult<Vec<VisualCaptureTarget>> {
        let mut targets = Vec::new();
        match Monitor::all() {
            Ok(monitors) => {
                for monitor in monitors {
                    let Ok(id) = monitor.id() else { continue };
                    let width = monitor.width().unwrap_or(0);
                    let height = monitor.height().unwrap_or(0);
                    if width == 0 || height == 0 {
                        continue;
                    }
                    let title = {
                        let name = monitor.name().unwrap_or_default();
                        if name.trim().is_empty() {
                            format!("Display {id}")
                        } else {
                            name
                        }
                    };
                    targets.push(VisualCaptureTarget {
                        kind: "display".into(),
                        id,
                        title,
                        app_name: "Display".into(),
                        width,
                        height,
                    });
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, "could not enumerate display capture targets");
            }
        }

        match Window::all() {
            Ok(windows) => {
                for window in windows {
                    let Ok(id) = window.id() else { continue };
                    if window.is_minimized().unwrap_or(false) {
                        continue;
                    }
                    let width = window.width().unwrap_or(0);
                    let height = window.height().unwrap_or(0);
                    if width == 0 || height == 0 {
                        continue;
                    }
                    let app_name = window.app_name().unwrap_or_default();
                    let title = window.title().unwrap_or_default();
                    if title.trim().is_empty() && app_name.trim().is_empty() {
                        continue;
                    }
                    targets.push(VisualCaptureTarget {
                        kind: "window".into(),
                        id,
                        title: if title.trim().is_empty() {
                            app_name.clone()
                        } else {
                            title
                        },
                        app_name,
                        width,
                        height,
                    });
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, "could not enumerate window capture targets");
            }
        }

        if targets.is_empty() {
            Err(AppError::Capture(
                "could not enumerate any screen or window capture targets".into(),
            ))
        } else {
            Ok(targets)
        }
    }

    pub fn capture_target(target: CaptureTarget) -> AppResult<CapturedFrame> {
        match target {
            CaptureTarget::Auto => Err(AppError::Capture(
                "automatic capture must resolve to a meeting window before capture".into(),
            )),
            CaptureTarget::Display { id } => {
                let monitor = Monitor::all()
                    .map_err(capture_error)?
                    .into_iter()
                    .find(|monitor| monitor.id().ok() == Some(id))
                    .ok_or_else(|| {
                        AppError::Capture("selected display is no longer available".into())
                    })?;
                frame_from_image(monitor.capture_image().map_err(capture_error)?)
            }
            CaptureTarget::Window { id } => {
                let window = Window::all()
                    .map_err(capture_error)?
                    .into_iter()
                    .find(|window| window.id().ok() == Some(id))
                    .ok_or_else(|| {
                        AppError::Capture("selected meeting window is no longer available".into())
                    })?;
                frame_from_image(window.capture_image().map_err(capture_error)?)
            }
        }
    }
}

/// Deterministic in-memory frames for tests and `MEMO_SYNTHETIC_CAPTURE=1`.
#[derive(Debug)]
pub struct SyntheticScreenCapture {
    width: u32,
    height: u32,
    counter: AtomicU64,
    target: RwLock<CaptureTarget>,
}

impl SyntheticScreenCapture {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            counter: AtomicU64::new(0),
            target: RwLock::new(CaptureTarget::Auto),
        }
    }

    pub fn frame(&self, seed: u8) -> CapturedFrame {
        let width = self.width;
        let height = self.height;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _y in 0..height {
            for x in 0..width {
                let stripe = ((x + seed as u32 * 20) / 24).is_multiple_of(2);
                let value = if stripe { 235 } else { 20 };
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        CapturedFrame {
            width,
            height,
            rgba,
        }
    }
}

impl Default for SyntheticScreenCapture {
    fn default() -> Self {
        Self::new(320, 180)
    }
}

impl ScreenCapture for SyntheticScreenCapture {
    fn capture(&self) -> AppResult<CapturedFrame> {
        let tick = self.counter.fetch_add(1, Ordering::Relaxed);
        Ok(self.frame((tick / 3) as u8))
    }

    fn set_target(&self, target: CaptureTarget) {
        if let Ok(mut guard) = self.target.write() {
            *guard = target;
        }
    }

    fn target(&self) -> CaptureTarget {
        self.target
            .read()
            .map(|guard| *guard)
            .unwrap_or(CaptureTarget::Auto)
    }

    fn list_targets(&self) -> AppResult<Vec<VisualCaptureTarget>> {
        Ok(vec![VisualCaptureTarget {
            kind: "display".into(),
            id: 1,
            title: "Synthetic Display (320x180)".into(),
            app_name: "Synthetic".into(),
            width: self.width,
            height: self.height,
        }])
    }
}

/// Test hook for the Tauri state; production uses the system backend.
pub fn default_backend() -> Box<dyn ScreenCapture> {
    if std::env::var("MEMO_SYNTHETIC_CAPTURE").as_deref() == Ok("1") {
        Box::new(SyntheticScreenCapture::default())
    } else {
        Box::new(SystemScreenCapture::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_frames_are_valid_and_change_over_time() {
        let capture = SyntheticScreenCapture::new(64, 48);
        let first = capture.capture().unwrap();
        assert_eq!(first.rgba.len(), 64 * 48 * 4);
        assert_eq!((first.width, first.height), (64, 48));
        let mut hashes = Vec::new();
        for _ in 0..6 {
            hashes.push(capture.capture().unwrap().dhash().unwrap());
        }
        assert!(hashes.windows(2).any(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn target_roundtrips_and_serializes_cleanly() {
        let capture = SyntheticScreenCapture::new(64, 48);
        assert_eq!(capture.target(), CaptureTarget::Auto);
        capture.set_target(CaptureTarget::Window { id: 42 });
        assert_eq!(capture.target(), CaptureTarget::Window { id: 42 });

        let json = serde_json::to_value(CaptureTarget::Window { id: 42 }).unwrap();
        assert_eq!(json["kind"], "window");
        assert_eq!(json["id"], 42);
    }

    #[test]
    fn automatic_capture_prefers_meeting_windows_and_never_generic_browser_windows() {
        let targets = vec![
            VisualCaptureTarget {
                kind: "window".into(),
                id: 1,
                title: "Inbox".into(),
                app_name: "Google Chrome".into(),
                width: 1920,
                height: 1080,
            },
            VisualCaptureTarget {
                kind: "window".into(),
                id: 2,
                title: "Weekly sync".into(),
                app_name: "Microsoft Teams".into(),
                width: 1280,
                height: 720,
            },
        ];
        assert_eq!(choose_automatic_meeting_window(&targets), Some(2));

        let browser_only = vec![targets[0].clone()];
        assert_eq!(choose_automatic_meeting_window(&browser_only), None);
        assert!(automatic_target(&browser_only).is_err());
    }

    #[test]
    fn automatic_capture_detects_browser_meeting_titles_and_excludes_usememo() {
        let targets = vec![
            VisualCaptureTarget {
                kind: "window".into(),
                id: 1,
                title: "UseMemo".into(),
                app_name: "UseMemo".into(),
                width: 1600,
                height: 1000,
            },
            VisualCaptureTarget {
                kind: "window".into(),
                id: 2,
                title: "Meet - weekly-sync".into(),
                app_name: "Google Chrome".into(),
                width: 1280,
                height: 720,
            },
        ];
        assert_eq!(choose_automatic_meeting_window(&targets), Some(2));
        assert_eq!(filter_capture_targets(targets).len(), 1);

        let meeting_about_usememo = vec![VisualCaptureTarget {
            kind: "window".into(),
            id: 3,
            title: "UseMemo launch - Google Meet".into(),
            app_name: "Google Chrome".into(),
            width: 1280,
            height: 720,
        }];
        assert_eq!(
            choose_automatic_meeting_window(&meeting_about_usememo),
            Some(3)
        );
    }

    #[test]
    fn automatic_capture_rejects_chat_home_windows_and_matches_prefixed_meet_titles() {
        let slack_chat = vec![VisualCaptureTarget {
            kind: "window".into(),
            id: 1,
            title: "general".into(),
            app_name: "Slack".into(),
            width: 1280,
            height: 720,
        }];
        assert_eq!(choose_automatic_meeting_window(&slack_chat), None);

        let macos_meet = vec![VisualCaptureTarget {
            kind: "window".into(),
            id: 2,
            title: "Google Chrome - Meet - product-sync".into(),
            app_name: "Google Chrome".into(),
            width: 1280,
            height: 720,
        }];
        assert_eq!(choose_automatic_meeting_window(&macos_meet), Some(2));

        let unrelated_middle_match = vec![VisualCaptureTarget {
            kind: "window".into(),
            id: 3,
            title: "Design notes - Meet - planning".into(),
            app_name: "Notes".into(),
            width: 1280,
            height: 720,
        }];
        assert_eq!(
            choose_automatic_meeting_window(&unrelated_middle_match),
            None
        );
    }

    #[test]
    fn rejects_invalid_frames() {
        assert!(CapturedFrame::new(0, 10, vec![]).is_err());
        assert!(CapturedFrame::new(10, 10, vec![0; 10]).is_err());
        assert!(CapturedFrame::new(10, 10, vec![0; 400]).is_ok());
    }
}
