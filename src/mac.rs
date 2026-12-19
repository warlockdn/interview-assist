use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use async_channel::{Receiver, Sender};
use gpui::{Bounds, Pixels, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{GEIST_MONO_REGULAR, preferences::Frame};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Editor {
    Composer = 0,
    BaseUrl,
    Model,
    Key,
    Prompt,
    SessionHeader,
    SpeechUrl,
    SpeechKey,
    LanguageHint,
}

unsafe extern "C" {
    fn ia_install(
        view: *mut c_void,
        context: *mut c_void,
        action: extern "C" fn(*mut c_void, u32),
        release: extern "C" fn(*mut c_void),
        font_bytes: *const u8,
        font_length: usize,
    );
    fn ia_show(view: *mut c_void);
    fn ia_set_stealth(view: *mut c_void, stealth: bool);
    fn ia_drag_region(view: *mut c_void, x: f64, y: f64, w: f64, h: f64);
    fn ia_set_frame(view: *mut c_void, x: f64, y: f64, w: f64, h: f64, collapsed: bool);
    fn ia_frame(view: *mut c_void, out: *mut f64) -> bool;
    fn ia_screen(view: *mut c_void, display: u32, actual: *mut u32, out: *mut f64) -> bool;
    fn ia_editor(view: *mut c_void, editor: u32, visible: bool, x: f64, y: f64, w: f64, h: f64);
    fn ia_editor_text(view: *mut c_void, editor: u32, out: *mut u8, capacity: usize) -> usize;
    fn ia_set_editor_text(view: *mut c_void, editor: u32, bytes: *const u8, length: usize);
    fn ia_composer_is_composing(view: *mut c_void) -> bool;
    fn ia_button(
        view: *mut c_void,
        id: u32,
        visible: bool,
        enabled: bool,
        label: *const c_char,
        tip: *const c_char,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    );
    fn ia_focus(view: *mut c_void, id: u32);
    fn ia_record_shortcut(view: *mut c_void, active: bool);
    fn ia_last_recorded_shortcut(view: *mut c_void, key_code: *mut u32, modifiers: *mut u32) -> bool;
}

fn view(window: &Window) -> *mut c_void {
    let handle = HasWindowHandle::window_handle(window).expect("missing AppKit view");
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        unreachable!("Interview Assist requires AppKit");
    };
    handle.ns_view.as_ptr()
}

// AppKit owns the sender with the view. Events reach GPUI after AppKit returns,
// so native input cannot reenter a borrowed GPUI window.
pub fn install(window: &Window) -> Receiver<u32> {
    extern "C" fn send(context: *mut c_void, action: u32) {
        let sender = unsafe { &*context.cast::<Sender<u32>>() };
        let _ = sender.try_send(action);
    }

    extern "C" fn release(context: *mut c_void) {
        drop(unsafe { Box::from_raw(context.cast::<Sender<u32>>()) });
    }

    let (sender, receiver) = async_channel::unbounded();
    let context = Box::into_raw(Box::new(sender)).cast();
    unsafe {
        ia_install(
            view(window),
            context,
            send,
            release,
            GEIST_MONO_REGULAR.as_ptr(),
            GEIST_MONO_REGULAR.len(),
        );
    }
    receiver
}

pub fn show(window: &Window) {
    unsafe { ia_show(view(window)) };
}

/// Excludes the panel from screen capture and hides the Dock icon and Cmd-Tab entry.
pub fn set_stealth(window: &Window, stealth: bool) {
    unsafe { ia_set_stealth(view(window), stealth) };
}

pub fn drag_region(window: &Window, bounds: Bounds<Pixels>) {
    let [x, y, w, h] = native_bounds(bounds);
    unsafe { ia_drag_region(view(window), x, y, w, h) };
}

pub fn set_frame(window: &Window, frame: Frame, collapsed: bool) {
    unsafe {
        ia_set_frame(
            view(window),
            frame.x,
            frame.y,
            frame.width,
            frame.height,
            collapsed,
        );
    }
}

pub fn frame(window: &Window) -> Option<Frame> {
    let mut rect = [0.; 4];
    unsafe { ia_frame(view(window), rect.as_mut_ptr()) }.then(|| from_native(rect))
}

pub fn screen(window: Option<&Window>, preferred: u32) -> Option<(u32, Frame)> {
    let mut id = 0;
    let mut rect = [0.; 4];
    let view = window.map_or(ptr::null_mut(), view);
    unsafe { ia_screen(view, preferred, &mut id, rect.as_mut_ptr()) }
        .then(|| (id, from_native(rect)))
}

fn from_native([x, y, width, height]: [f64; 4]) -> Frame {
    Frame {
        x,
        y,
        width,
        height,
    }
}

pub fn editor(window: &Window, editor: Editor, bounds: Option<Bounds<Pixels>>) {
    let [x, y, w, h] = bounds.map_or([0.; 4], native_bounds);
    unsafe { ia_editor(view(window), editor as u32, bounds.is_some(), x, y, w, h) };
}

pub fn editor_text(window: &Window, editor: Editor) -> String {
    let raw = view(window);
    let length = unsafe { ia_editor_text(raw, editor as u32, ptr::null_mut(), 0) };
    if length == 0 {
        return String::new();
    }
    let mut bytes = vec![0u8; length];
    let copied = unsafe { ia_editor_text(raw, editor as u32, bytes.as_mut_ptr(), bytes.len()) };
    if copied == 0 {
        return String::new();
    }
    bytes.truncate(copied.min(length));
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn set_editor_text(window: &Window, editor: Editor, text: &str) {
    let bytes = text.as_bytes();
    let pointer = if bytes.is_empty() {
        ptr::null()
    } else {
        bytes.as_ptr()
    };
    unsafe { ia_set_editor_text(view(window), editor as u32, pointer, bytes.len()) };
}

pub fn composer_is_composing(window: &Window) -> bool {
    unsafe { ia_composer_is_composing(view(window)) }
}

pub fn button(
    window: &Window,
    id: u32,
    label: &CStr,
    tip: &CStr,
    enabled: bool,
    bounds: Option<Bounds<Pixels>>,
) {
    let [x, y, w, h] = bounds.map_or([0.; 4], native_bounds);
    unsafe {
        ia_button(
            view(window),
            id,
            bounds.is_some(),
            enabled,
            label.as_ptr(),
            tip.as_ptr(),
            x,
            y,
            w,
            h,
        );
    }
}

pub fn focus(window: &Window, id: u32) {
    unsafe { ia_focus(view(window), id) };
}

pub fn set_recording_shortcut(window: &Window, active: bool) {
    unsafe { ia_record_shortcut(view(window), active) };
}

pub fn last_recorded_shortcut(window: &Window) -> Option<(u32, u32)> {
    let mut key_code = 0u32;
    let mut modifiers = 0u32;
    unsafe { ia_last_recorded_shortcut(view(window), &mut key_code, &mut modifiers) }
        .then_some((key_code, modifiers))
}

fn native_bounds(bounds: Bounds<Pixels>) -> [f64; 4] {
    [
        bounds.origin.x.to_f64(),
        bounds.origin.y.to_f64(),
        bounds.size.width.to_f64(),
        bounds.size.height.to_f64(),
    ]
}
