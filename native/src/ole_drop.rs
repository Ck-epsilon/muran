//! Windows OLE link drops.
//!
//! Winit's `drag_and_drop` support only reads `CF_HDROP`; its `IDropTarget`
//! never exposes a web page's `text/plain` or HTML fragment to egui. A window
//! can have only one registered drop target, so after winit has created and
//! registered its target we replace that registration with this one. Both
//! file paths and link-capable text formats are then handed to the same inbox
//! reception state as before.
//!
//! The OLE callbacks only copy the `IDataObject` into an owned payload and put
//! that payload in a mailbox. The eframe UI thread drains the mailbox from
//! `pages::poll_input`, so no application state is touched from COM.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// Bound for one clipboard allocation. Browser HTML fragments are normally a
/// few KiB; the cap keeps a drag source from making the UI allocate arbitrarily
/// while still leaving generous room for real page fragments.
pub(crate) const MAX_FORMAT_BYTES: usize = 1024 * 1024;

/// The four text slots `Transfer.tsx::droppedText` reads, in that order.
///
/// `seen` records whether at least one format was offered, even when its data
/// could not be read. Tauri distinguishes "the type can carry a link" (show
/// the drop overlay and try to inspect) from "the type was not offered".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DroppedText {
    pub(crate) seen: bool,
    pub(crate) uri_list: Option<String>,
    pub(crate) download_url: Option<String>,
    pub(crate) plain: Option<String>,
    pub(crate) html: Option<String>,
}

impl DroppedText {
    /// Mirrors `[uri-list, DownloadURL, plain, html].filter(Boolean).join("\n")`
    /// from the old Tauri window drop handler.
    pub(crate) fn joined(&self) -> String {
        let values = [
            self.uri_list.as_deref(),
            self.download_url.as_deref(),
            self.plain.as_deref(),
            self.html.as_deref(),
        ];
        let mut joined = String::new();
        for value in values
            .into_iter()
            .flatten()
            .filter(|value| !value.is_empty())
        {
            if !joined.is_empty() {
                joined.push('\n');
            }
            joined.push_str(value);
        }
        joined
    }
}

/// Owned data copied out of one OLE `Drop`. Text formats take precedence over
/// files, exactly as in the old DOM handler (`Files` alone gets the local-file
/// notice, while any recognised text format goes through `droppedText`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OleDrop {
    pub(crate) files: Vec<PathBuf>,
    pub(crate) text: DroppedText,
}

impl OleDrop {
    pub(crate) fn can_carry_link(&self) -> bool {
        self.text.seen || !self.files.is_empty()
    }
}

/// What a hovering drag can show without repeating the expensive `GetData`
/// calls on every `DragOver`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DropHover {
    pub(crate) text_seen: bool,
    pub(crate) files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DropEvents {
    pub(crate) drops: Vec<OleDrop>,
    pub(crate) hover: Option<DropHover>,
}

#[derive(Default)]
struct DropMailbox {
    drops: VecDeque<OleDrop>,
    hover: Option<DropHover>,
}

fn lock_mailbox(mailbox: &Arc<Mutex<DropMailbox>>) -> MutexGuard<'_, DropMailbox> {
    // A panic while holding the mailbox must not turn every later OLE callback
    // into a panic across the FFI boundary.
    mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn decode_utf16_units(mut units: Vec<u16>) -> String {
    if let Some(nul) = units.iter().position(|&unit| unit == 0) {
        units.truncate(nul);
    }
    String::from_utf16_lossy(&units)
}

/// `CF_UNICODETEXT` is NUL-terminated UTF-16LE. The allocation may be bounded
/// in the middle of its terminator, so an odd trailing byte is ignored.
pub(crate) fn decode_unicode(bytes: &[u8]) -> String {
    let units = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    decode_utf16_units(units)
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let units = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    decode_utf16_units(units)
}

fn looks_like_utf16(bytes: &[u8], big_endian: bool) -> bool {
    let pairs = bytes.len() / 2;
    if pairs < 2 {
        return false;
    }
    let sample = pairs.min(128);
    let mut zero_on_low = 0usize;
    let mut zero_on_high = 0usize;
    for pair in bytes.chunks_exact(2).take(sample) {
        if big_endian {
            zero_on_low += usize::from(pair[0] == 0);
            zero_on_high += usize::from(pair[1] == 0);
        } else {
            zero_on_low += usize::from(pair[1] == 0);
            zero_on_high += usize::from(pair[0] == 0);
        }
    }
    zero_on_low >= sample * 3 / 4 && zero_on_high <= sample / 4
}

/// Registered text formats do not carry a single universal encoding. Chromium
/// uses UTF-16 for `DownloadURL`, MIME formats are UTF-8 (sometimes with a BOM),
/// and `CF_TEXT` is ANSI. ASCII URLs survive every branch, while BOMs and
/// obvious UTF-16 are decoded explicitly. The lossy branches never panic on a
/// malformed drag source.
pub(crate) fn decode_8bit_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest)
            .trim_end_matches('\0')
            .to_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_unicode(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16be(rest);
    }
    if looks_like_utf16(bytes, false) {
        return decode_unicode(bytes);
    }
    if looks_like_utf16(bytes, true) {
        return decode_utf16be(bytes);
    }
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .to_owned()
}

/// Return the fragment selected by a Windows `HTML Format` header.
///
/// `None` means the bytes are not a CF_HTML block and should be decoded as
/// plain HTML. `Some` with a valid range returns that fragment. A recognised
/// header with invalid ranges is never allowed to leak its `SourceURL:` or
/// other metadata into link parsing: its body after the header is used, or an
/// empty fragment if even the header terminator is malformed.
fn cf_html_fragment(raw: &[u8]) -> Option<&[u8]> {
    if !raw.starts_with(b"Version:") {
        return None;
    }
    let limit = raw.len().min(64 * 1024);
    let mut fields: Vec<(&[u8], &[u8])> = Vec::new();
    let mut pos = 0usize;
    let mut body_start = None;
    while pos < limit {
        let newline = raw[pos..limit].iter().position(|&byte| byte == b'\n');
        let (line_end, next) = match newline {
            Some(offset) => (pos + offset, pos + offset + 1),
            None => (limit, limit),
        };
        let mut line = &raw[pos..line_end];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() {
            body_start = Some(next);
            break;
        }
        if let Some(colon) = line.iter().position(|&byte| byte == b':') {
            fields.push((&line[..colon], &line[colon + 1..]));
        }
        if newline.is_none() {
            break;
        }
        pos = next;
    }
    let body_start = match body_start {
        Some(value) => value,
        None => return Some(&[]),
    };
    let number = |key: &[u8]| -> Option<usize> {
        let (_, value) = fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))?;
        let value = std::str::from_utf8(value).ok()?.trim();
        let value = value.parse::<i64>().ok()?;
        usize::try_from(value).ok()
    };
    let range = |start_key: &[u8], end_key: &[u8]| -> Option<&[u8]> {
        let start = number(start_key)?;
        let end = number(end_key)?;
        if start < end && end <= raw.len() {
            raw.get(start..end)
        } else {
            None
        }
    };
    if let Some(fragment) = range(b"StartFragment", b"EndFragment") {
        return Some(fragment);
    }
    if let Some(html) = range(b"StartHTML", b"EndHTML") {
        return Some(html);
    }
    Some(&raw[body_start..])
}

fn decode_html_bytes(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let body = cf_html_fragment(bytes).unwrap_or(bytes);
    String::from_utf8_lossy(body)
        .trim_end_matches('\0')
        .to_owned()
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{Ref, PCWSTR};
    use windows::Win32::Foundation::{HGLOBAL, HWND, POINTL};
    use windows::Win32::System::Com::{
        IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
    };
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::{
        IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
        CF_HDROP, CF_TEXT, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
    };
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    /// Owns an HGLOBAL returned by `IDataObject::GetData`. Releasing the medium
    /// with `ReleaseStgMedium` is the caller's responsibility even when the
    /// returned data is malformed or the selected decoder returns `None`.
    struct StgMediumGuard(STGMEDIUM);

    impl StgMediumGuard {
        fn hglobal(&self) -> Option<HGLOBAL> {
            if self.0.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
                return None;
            }
            let hglobal = unsafe { self.0.u.hGlobal };
            (!hglobal.is_invalid()).then_some(hglobal)
        }
    }

    impl Drop for StgMediumGuard {
        fn drop(&mut self) {
            unsafe { ReleaseStgMedium(&mut self.0) };
        }
    }

    fn format_etc(cf_format: u16) -> FORMATETC {
        FORMATETC {
            cfFormat: cf_format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    fn registered_format(name: &str) -> Option<u16> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let value = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
        (value != 0 && value <= u16::MAX as u32).then_some(value as u16)
    }

    fn offered(data: &IDataObject, cf_format: u16) -> bool {
        let format = format_etc(cf_format);
        unsafe { data.QueryGetData(&format).is_ok() }
    }

    fn get_medium(data: &IDataObject, cf_format: u16) -> Option<StgMediumGuard> {
        let format = format_etc(cf_format);
        unsafe { data.GetData(&format).ok().map(StgMediumGuard) }
    }

    fn read_hglobal(hglobal: HGLOBAL) -> Option<Vec<u8>> {
        unsafe {
            let size = GlobalSize(hglobal);
            if size == 0 {
                return Some(Vec::new());
            }
            let pointer = GlobalLock(hglobal);
            if pointer.is_null() {
                return None;
            }
            let length = size.min(MAX_FORMAT_BYTES);
            let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), length).to_vec();
            let _ = GlobalUnlock(hglobal);
            Some(bytes)
        }
    }

    #[derive(Clone, Copy)]
    enum TextEncoding {
        Unicode,
        EightBit,
        Html,
    }

    fn read_text_format(
        data: &IDataObject,
        cf_format: u16,
        encoding: TextEncoding,
    ) -> Option<String> {
        let medium = get_medium(data, cf_format)?;
        let hglobal = medium.hglobal()?;
        let bytes = read_hglobal(hglobal)?;
        Some(match encoding {
            TextEncoding::Unicode => decode_unicode(&bytes),
            TextEncoding::EightBit => decode_8bit_text(&bytes),
            TextEncoding::Html => decode_html_bytes(&bytes),
        })
    }

    fn read_text_slot(
        data: &IDataObject,
        formats: &[(Option<u16>, TextEncoding)],
    ) -> (bool, Option<String>) {
        let mut seen = false;
        let mut empty = None;
        for (format, encoding) in formats {
            let Some(format) = *format else { continue };
            if !offered(data, format) {
                continue;
            }
            seen = true;
            if let Some(value) = read_text_format(data, format, *encoding) {
                if !value.is_empty() {
                    return (true, Some(value));
                }
                empty.get_or_insert(value);
            }
        }
        (seen, empty)
    }

    fn read_hdrop(data: &IDataObject) -> Vec<PathBuf> {
        let Some(medium) = get_medium(data, CF_HDROP.0) else {
            return Vec::new();
        };
        let Some(hglobal) = medium.hglobal() else {
            return Vec::new();
        };
        extract_hdrop(HDROP(hglobal.0))
    }

    fn extract_hdrop(hdrop: HDROP) -> Vec<PathBuf> {
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut paths = Vec::new();
        // A real drag is a handful of files. Bound a malicious CF_HDROP list as
        // well as each individual path (the Win32 extended maximum is 32767).
        for index in 0..count.min(4096) {
            let length = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
            if length == 0 || length > 32767 {
                continue;
            }
            let mut buffer = vec![0u16; length + 1];
            let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
            if copied == 0 {
                continue;
            }
            buffer.truncate(copied);
            paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buffer)));
        }
        paths
    }

    fn read_payload(data: &IDataObject) -> OleDrop {
        let uri_formats = [
            (registered_format("text/uri-list"), TextEncoding::EightBit),
            (
                registered_format("UniformResourceLocatorW"),
                TextEncoding::Unicode,
            ),
            (
                registered_format("UniformResourceLocator"),
                TextEncoding::EightBit,
            ),
        ];
        let (uri_seen, uri_list) = read_text_slot(data, &uri_formats);
        let (download_seen, download_url) = read_text_slot(
            data,
            &[(registered_format("DownloadURL"), TextEncoding::EightBit)],
        );
        let plain_formats = [
            (Some(CF_UNICODETEXT.0), TextEncoding::Unicode),
            (Some(CF_TEXT.0), TextEncoding::EightBit),
            (registered_format("text/plain"), TextEncoding::EightBit),
        ];
        let (plain_seen, plain) = read_text_slot(data, &plain_formats);
        let html_formats = [
            (registered_format("HTML Format"), TextEncoding::Html),
            (registered_format("text/html"), TextEncoding::Html),
        ];
        let (html_seen, html) = read_text_slot(data, &html_formats);
        OleDrop {
            files: read_hdrop(data),
            text: DroppedText {
                seen: uri_seen || download_seen || plain_seen || html_seen,
                uri_list,
                download_url,
                plain,
                html,
            },
        }
    }

    fn set_effect(drop_effect: *mut DROPEFFECT, effect: DROPEFFECT) {
        if !drop_effect.is_null() {
            unsafe { *drop_effect = effect };
        }
    }

    fn wake(wake: &Option<egui::Context>) {
        if let Some(context) = wake {
            context.request_repaint();
        }
    }

    #[windows::core::implement(IDropTarget)]
    struct OleDropTarget {
        mailbox: Arc<Mutex<DropMailbox>>,
        wake: Option<egui::Context>,
    }

    impl IDropTarget_Impl for OleDropTarget_Impl {
        fn DragEnter(
            &self,
            pdataobj: Ref<IDataObject>,
            _grfkeystate: MODIFIERKEYS_FLAGS,
            _pt: &POINTL,
            drop_effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let payload = pdataobj.as_ref().map(read_payload);
            let accepted = payload.as_ref().is_some_and(OleDrop::can_carry_link);
            {
                let mut mailbox = lock_mailbox(&self.mailbox);
                mailbox.hover = payload
                    .as_ref()
                    .filter(|_| accepted)
                    .map(|payload| DropHover {
                        text_seen: payload.text.seen,
                        files: payload.files.clone(),
                    });
            }
            set_effect(
                drop_effect,
                if accepted {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                },
            );
            // A new gesture makes the overlay appear; do not wait for the next
            // scheduled egui frame.
            wake(&self.wake);
            Ok(())
        }

        fn DragOver(
            &self,
            _grfkeystate: MODIFIERKEYS_FLAGS,
            _pt: &POINTL,
            drop_effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let accepting = lock_mailbox(&self.mailbox).hover.is_some();
            set_effect(
                drop_effect,
                if accepting {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                },
            );
            Ok(())
        }

        fn DragLeave(&self) -> windows::core::Result<()> {
            let changed = {
                let mut mailbox = lock_mailbox(&self.mailbox);
                let changed = mailbox.hover.is_some();
                mailbox.hover = None;
                changed
            };
            if changed {
                wake(&self.wake);
            }
            Ok(())
        }

        fn Drop(
            &self,
            pdataobj: Ref<IDataObject>,
            _grfkeystate: MODIFIERKEYS_FLAGS,
            _pt: &POINTL,
            drop_effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let payload = pdataobj.as_ref().map(read_payload);
            let accepted = payload.as_ref().is_some_and(OleDrop::can_carry_link);
            {
                let mut mailbox = lock_mailbox(&self.mailbox);
                mailbox.hover = None;
                if accepted {
                    if let Some(payload) = payload {
                        mailbox.drops.push_back(payload);
                    }
                }
            }
            set_effect(
                drop_effect,
                if accepted {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                },
            );
            wake(&self.wake);
            Ok(())
        }
    }

    struct RegisteredDrop {
        hwnd: HWND,
        target: IDropTarget,
        mailbox: Arc<Mutex<DropMailbox>>,
        wake: Option<egui::Context>,
    }

    /// The live OLE drop registration for the root native window.
    #[derive(Default)]
    pub(crate) struct WindowDrop {
        inner: Option<RegisteredDrop>,
    }

    impl WindowDrop {
        /// Replace winit's one `IDropTarget` registration. The caller must run
        /// on the window's thread after winit has called `OleInitialize`.
        pub(crate) fn install(
            hwnd_raw: isize,
            wake: Option<egui::Context>,
        ) -> Result<Self, String> {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            if hwnd.is_invalid() {
                return Err("window handle is null".to_owned());
            }
            let mailbox = Arc::new(Mutex::new(DropMailbox::default()));
            let target: IDropTarget = OleDropTarget {
                mailbox: mailbox.clone(),
                wake: wake.clone(),
            }
            .into();
            // Winit registered a CF_HDROP-only target when it created the
            // window. A second registration is rejected with
            // DRAGDROP_E_ALREADYREGISTERED, so this existing registration
            // must be revoked first. Its handler stays owned by winit until
            // the window is destroyed, which is harmless after revocation.
            let previous = unsafe { RevokeDragDrop(hwnd) };
            let registration = unsafe { RegisterDragDrop(hwnd, &target) };
            if let Err(error) = registration {
                let previous = match previous {
                    Ok(()) => "replaced".to_owned(),
                    Err(error) => format!("absent (0x{:08X})", error.code().0 as u32),
                };
                return Err(format!(
                    "RegisterDragDrop failed (0x{:08X}: {}); previous target: {}",
                    error.code().0 as u32,
                    error.message(),
                    previous
                ));
            }
            Ok(Self {
                inner: Some(RegisteredDrop {
                    hwnd,
                    target,
                    mailbox,
                    wake,
                }),
            })
        }

        pub(crate) fn poll_events(&self) -> DropEvents {
            let Some(inner) = &self.inner else {
                return DropEvents::default();
            };
            let mut mailbox = lock_mailbox(&inner.mailbox);
            DropEvents {
                drops: mailbox.drops.drain(..).collect(),
                hover: mailbox.hover.clone(),
            }
        }

        /// Root viewports are hidden without being destroyed when the app goes
        /// to the tray/sill. Anything left from a drag that crossed the hide
        /// transition must not replay when the main window returns.
        pub(crate) fn clear_transient(&self) {
            let Some(inner) = &self.inner else {
                return;
            };
            let changed = {
                let mut mailbox = lock_mailbox(&inner.mailbox);
                let changed = mailbox.hover.is_some() || !mailbox.drops.is_empty();
                mailbox.hover = None;
                mailbox.drops.clear();
                changed
            };
            if changed {
                wake(&inner.wake);
            }
        }

        /// Revoke before any viewport closes. Idempotent; also called by Drop.
        pub(crate) fn shutdown(&mut self) {
            let Some(inner) = self.inner.take() else {
                return;
            };
            // Winit's WM_DESTROY handler also calls RevokeDragDrop on this
            // HWND. If it ran first this returns an error; that is fine, the
            // registration is already gone. Never call RegisterDragDrop again
            // after shutdown.
            unsafe {
                let _ = RevokeDragDrop(inner.hwnd);
            }
            let changed = {
                let mut mailbox = lock_mailbox(&inner.mailbox);
                let changed = mailbox.hover.is_some() || !mailbox.drops.is_empty();
                mailbox.hover = None;
                mailbox.drops.clear();
                changed
            };
            if changed {
                wake(&inner.wake);
            }
            // Drop the COM reference only after the window no longer points at
            // the target.
            drop(inner.target);
        }

        #[cfg(test)]
        pub(crate) fn target_for_test(&self) -> Option<&IDropTarget> {
            self.inner.as_ref().map(|inner| &inner.target)
        }
    }

    impl Drop for WindowDrop {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    #[cfg(test)]
    mod integration_tests {
        use super::*;
        use std::mem::ManuallyDrop;
        use std::sync::{Arc, Mutex};
        use windows::core::{implement, w, Error};
        use windows::Win32::Foundation::{
            GlobalFree, DRAGDROP_E_ALREADYREGISTERED, DV_E_FORMATETC, E_NOTIMPL,
        };
        use windows::Win32::System::Com::{
            IAdviseSink, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM_0,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        use windows::Win32::UI::Shell::DROPFILES;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        use windows_core::BOOL as CoreBool;

        struct OleGuard;

        impl OleGuard {
            fn new() -> Self {
                unsafe { OleInitialize(None) }.expect("OleInitialize for the test thread");
                Self
            }
        }

        impl Drop for OleGuard {
            fn drop(&mut self) {
                unsafe { OleUninitialize() };
            }
        }

        struct HiddenWindow(HWND);

        impl HiddenWindow {
            fn new() -> Self {
                let hwnd = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        w!("STATIC"),
                        w!("Muran OLE drop integration probe"),
                        WINDOW_STYLE(0),
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .expect("create hidden native window");
                Self(hwnd)
            }
        }

        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                unsafe {
                    let _ = RevokeDragDrop(self.0);
                    let _ = DestroyWindow(self.0);
                }
            }
        }

        #[implement(IDataObject)]
        struct FixtureDataObject {
            formats: Vec<(u16, Vec<u8>)>,
        }

        impl FixtureDataObject {
            fn new(formats: Vec<(u16, Vec<u8>)>) -> Self {
                Self { formats }
            }

            fn find(&self, format: &FORMATETC) -> Option<&(u16, Vec<u8>)> {
                if !format.ptd.is_null()
                    || format.dwAspect != DVASPECT_CONTENT.0
                    || format.lindex != -1
                    || format.tymed & TYMED_HGLOBAL.0 as u32 == 0
                {
                    return None;
                }
                self.formats
                    .iter()
                    .find(|(cf_format, _)| *cf_format == format.cfFormat)
            }
        }

        fn hglobal_from_bytes(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
            unsafe {
                let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
                let pointer = GlobalLock(hglobal);
                if pointer.is_null() {
                    let _ = GlobalFree(Some(hglobal));
                    return Err(Error::from_thread());
                }
                if !bytes.is_empty() {
                    std::ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        pointer.cast::<u8>(),
                        bytes.len(),
                    );
                }
                let _ = GlobalUnlock(hglobal);
                Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: hglobal },
                    pUnkForRelease: ManuallyDrop::new(None),
                })
            }
        }

        impl IDataObject_Impl for FixtureDataObject_Impl {
            fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
                let format = unsafe { pformatetcin.as_ref() }
                    .ok_or_else(|| Error::from_hresult(DV_E_FORMATETC))?;
                let (_, bytes) = self
                    .find(format)
                    .ok_or_else(|| Error::from_hresult(DV_E_FORMATETC))?;
                hglobal_from_bytes(bytes)
            }

            fn GetDataHere(
                &self,
                _pformatetc: *const FORMATETC,
                _pmedium: *mut STGMEDIUM,
            ) -> windows::core::Result<()> {
                Err(Error::from_hresult(E_NOTIMPL))
            }

            fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows::core::HRESULT {
                let Some(format) = (unsafe { pformatetc.as_ref() }) else {
                    return DV_E_FORMATETC;
                };
                if self.find(format).is_some() {
                    windows::Win32::Foundation::S_OK
                } else {
                    DV_E_FORMATETC
                }
            }

            fn GetCanonicalFormatEtc(
                &self,
                _pformatectin: *const FORMATETC,
                _pformatetcout: *mut FORMATETC,
            ) -> windows::core::HRESULT {
                DV_E_FORMATETC
            }

            fn SetData(
                &self,
                _pformatetc: *const FORMATETC,
                _pmedium: *const STGMEDIUM,
                _frelease: CoreBool,
            ) -> windows::core::Result<()> {
                Err(Error::from_hresult(E_NOTIMPL))
            }

            fn EnumFormatEtc(&self, _dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
                Err(Error::from_hresult(E_NOTIMPL))
            }

            fn DAdvise(
                &self,
                _pformatetc: *const FORMATETC,
                _advf: u32,
                _padvsink: Ref<IAdviseSink>,
            ) -> windows::core::Result<u32> {
                Err(Error::from_hresult(E_NOTIMPL))
            }

            fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
                Err(Error::from_hresult(E_NOTIMPL))
            }

            fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
                Err(Error::from_hresult(E_NOTIMPL))
            }
        }

        fn utf16_plain(text: &str) -> Vec<u8> {
            text.encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect()
        }

        fn hdrop_bytes(paths: &[&str]) -> Vec<u8> {
            let mut wide: Vec<u16> = paths
                .iter()
                .flat_map(|path| path.encode_utf16().chain(std::iter::once(0)))
                .collect();
            wide.push(0);
            let dropfiles = DROPFILES {
                pFiles: std::mem::size_of::<DROPFILES>() as u32,
                pt: windows::Win32::Foundation::POINT { x: 0, y: 0 },
                fNC: CoreBool(0),
                fWide: CoreBool(1),
            };
            let mut bytes = vec![0u8; std::mem::size_of::<DROPFILES>()];
            unsafe {
                std::ptr::write_unaligned(bytes.as_mut_ptr().cast::<DROPFILES>(), dropfiles);
            }
            for unit in wide {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes
        }

        fn html_format_block(fragment: &str, source_url: &str) -> Vec<u8> {
            let prefix = "<html><body>\r\n<!--StartFragment-->";
            let suffix = "<!--EndFragment-->\r\n</body></html>";
            let header = |start_html: usize,
                          end_html: usize,
                          start_fragment: usize,
                          end_fragment: usize| {
                format!(
                    "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\nSourceURL:{source_url}\r\n\r\n"
                )
            };
            let header_len = header(0, 0, 0, 0).len();
            let start_fragment = header_len + prefix.len();
            let end_fragment = start_fragment + fragment.len();
            let end_html = end_fragment + suffix.len();
            let header = header(header_len, end_html, start_fragment, end_fragment);
            assert_eq!(header.len(), header_len);
            let mut raw = header.into_bytes();
            raw.extend_from_slice(prefix.as_bytes());
            raw.extend_from_slice(fragment.as_bytes());
            raw.extend_from_slice(suffix.as_bytes());
            raw
        }

        fn enter(target: &IDropTarget, data: &IDataObject) -> DROPEFFECT {
            let mut effect = DROPEFFECT_NONE;
            unsafe {
                target
                    .DragEnter(
                        data,
                        MODIFIERKEYS_FLAGS(0),
                        POINTL { x: 0, y: 0 },
                        &mut effect,
                    )
                    .expect("DragEnter")
            };
            effect
        }

        fn over_effect(target: &IDropTarget) -> DROPEFFECT {
            let mut effect = DROPEFFECT_NONE;
            unsafe {
                target
                    .DragOver(MODIFIERKEYS_FLAGS(0), POINTL { x: 0, y: 0 }, &mut effect)
                    .expect("DragOver")
            };
            effect
        }

        fn perform_drop(target: &IDropTarget, data: &IDataObject) -> DROPEFFECT {
            let mut effect = DROPEFFECT_NONE;
            unsafe {
                target
                    .Drop(
                        data,
                        MODIFIERKEYS_FLAGS(0),
                        POINTL { x: 0, y: 0 },
                        &mut effect,
                    )
                    .expect("Drop")
            };
            effect
        }

        #[test]
        fn real_registered_ole_target_replaces_an_existing_target_and_delivers_window_drops() {
            let _ole = OleGuard::new();
            let window = HiddenWindow::new();
            let dummy: IDropTarget = OleDropTarget {
                mailbox: Arc::new(Mutex::new(DropMailbox::default())),
                wake: None,
            }
            .into();

            // Winit already owns the only IDropTarget slot. Registering another
            // target fails with DRAGDROP_E_ALREADYREGISTERED until it is revoked.
            unsafe { RegisterDragDrop(window.0, &dummy) }.expect("simulate winit's registration");
            let occupied = unsafe { RegisterDragDrop(window.0, &dummy) }.unwrap_err();
            assert_eq!(occupied.code(), DRAGDROP_E_ALREADYREGISTERED);
            eprintln!(
                "[ole-integration] pre-existing target: second RegisterDragDrop = DRAGDROP_E_ALREADYREGISTERED (0x{:08X})",
                occupied.code().0 as u32
            );

            let mut window_drop = WindowDrop::install(window.0 .0 as isize, None)
                .expect("WindowDrop::install revokes winit and registers ours");
            let occupied = unsafe { RegisterDragDrop(window.0, &dummy) }.unwrap_err();
            assert_eq!(occupied.code(), DRAGDROP_E_ALREADYREGISTERED);
            eprintln!(
                "[ole-integration] WindowDrop::install replaced the previous target; another registration is still DRAGDROP_E_ALREADYREGISTERED"
            );
            assert!(window_drop.target_for_test().is_some());

            {
                let target = window_drop.target_for_test().expect("registered target");
                let url = "https://asmr.one/work/RJ01717220";
                let data: IDataObject =
                    FixtureDataObject::new(vec![(CF_UNICODETEXT.0, utf16_plain(url))]).into();
                assert_eq!(enter(target, &data), DROPEFFECT_COPY);
                let hover = window_drop
                    .poll_events()
                    .hover
                    .expect("text-capable hover is visible");
                assert!(hover.text_seen && hover.files.is_empty());
                assert_eq!(over_effect(target), DROPEFFECT_COPY);
                assert_eq!(perform_drop(target, &data), DROPEFFECT_COPY);
                let events = window_drop.poll_events();
                assert_eq!(events.drops.len(), 1);
                assert!(events.hover.is_none());
                let dropped = &events.drops[0];
                assert!(dropped.text.seen);
                assert_eq!(dropped.text.plain.as_deref(), Some(url));
                assert!(dropped.files.is_empty());
                assert_eq!(
                    crate::backend::download::parse_work_reference(&dropped.text.joined()),
                    Some("RJ01717220".to_owned())
                );
                let drained = window_drop.poll_events();
                assert!(drained.drops.is_empty() && drained.hover.is_none());
                eprintln!(
                    "[ole-integration] CF_UNICODETEXT DragEnter/DragOver/Drop: COPY; one plain drop parsed as RJ01717220; mailbox drained"
                );

                // DragLeave clears the hover; a subsequent DragOver without a
                // fresh enter must not re-accept.
                assert_eq!(enter(target, &data), DROPEFFECT_COPY);
                assert!(window_drop.poll_events().hover.is_some());
                unsafe { target.DragLeave() }.expect("DragLeave");
                assert!(window_drop.poll_events().hover.is_none());
                let mut effect = DROPEFFECT_COPY;
                unsafe {
                    target
                        .DragOver(MODIFIERKEYS_FLAGS(0), POINTL { x: 0, y: 0 }, &mut effect)
                        .expect("DragOver after leave")
                };
                assert_eq!(effect, DROPEFFECT_NONE);
                eprintln!(
                    "[ole-integration] DragLeave cleared hover; following DragOver reset effect to DROPEFFECT_NONE"
                );

                let unsupported: IDataObject = FixtureDataObject::new(vec![(
                    registered_format("Muran.UnsupportedProbe").unwrap(),
                    b"not a drop format".to_vec(),
                )])
                .into();
                let mut effect = DROPEFFECT_COPY;
                unsafe {
                    target
                        .DragEnter(
                            &unsupported,
                            MODIFIERKEYS_FLAGS(0),
                            POINTL { x: 0, y: 0 },
                            &mut effect,
                        )
                        .expect("DragEnter unsupported")
                };
                assert_eq!(effect, DROPEFFECT_NONE);
                assert!(window_drop.poll_events().hover.is_none());
                let mut dropped_effect = DROPEFFECT_COPY;
                unsafe {
                    target
                        .Drop(
                            &unsupported,
                            MODIFIERKEYS_FLAGS(0),
                            POINTL { x: 0, y: 0 },
                            &mut dropped_effect,
                        )
                        .expect("Drop unsupported")
                };
                assert_eq!(dropped_effect, DROPEFFECT_NONE);
                assert!(window_drop.poll_events().drops.is_empty());
                eprintln!(
                    "[ole-integration] unsupported format: DragEnter/Drop = DROPEFFECT_NONE; no hover or drop queued"
                );
            }

            {
                let target = window_drop.target_for_test().expect("registered target");
                let link = "https://asmr.one/work/RJ01717220";
                let local = r"C:\Music\relief\scene.flac";
                let data: IDataObject =
                    FixtureDataObject::new(vec![(CF_HDROP.0, hdrop_bytes(&[link, local]))]).into();
                assert_eq!(enter(target, &data), DROPEFFECT_COPY);
                let hover = window_drop
                    .poll_events()
                    .hover
                    .expect("CF_HDROP hover is visible");
                assert!(!hover.text_seen);
                assert_eq!(hover.files, vec![PathBuf::from(link), PathBuf::from(local)]);
                assert_eq!(over_effect(target), DROPEFFECT_COPY);
                assert_eq!(perform_drop(target, &data), DROPEFFECT_COPY);
                let events = window_drop.poll_events();
                assert_eq!(events.drops.len(), 1);
                assert!(!events.drops[0].text.seen);
                assert_eq!(
                    events.drops[0].files,
                    vec![PathBuf::from(link), PathBuf::from(local)]
                );
                assert_eq!(
                    crate::backend::download::parse_work_reference(
                        &events.drops[0].files[0].to_string_lossy()
                    ),
                    Some("RJ01717220".to_owned())
                );
                eprintln!(
                    "[ole-integration] real CF_HDROP DROPFILES decoded two wide paths; link and local file preserved"
                );
            }

            {
                let target = window_drop.target_for_test().expect("registered target");
                let uri_list = "https://asmr.one/work/RJ01717220";
                let download = "https://asmr.one/api/download/RJ01717220";
                let plain = "Plain window title";
                let fragment = "<a href=\"https://asmr.one/work/RJ01717220?from=ole\">作品</a>";
                let html = html_format_block(fragment, "https://evil.test/work/RJ99999999");
                let data: IDataObject = FixtureDataObject::new(vec![
                    (
                        registered_format("text/uri-list").expect("text/uri-list format"),
                        uri_list.as_bytes().to_vec(),
                    ),
                    (
                        registered_format("DownloadURL").expect("DownloadURL format"),
                        download.as_bytes().to_vec(),
                    ),
                    (CF_UNICODETEXT.0, utf16_plain(plain)),
                    (
                        registered_format("HTML Format").expect("HTML Format clipboard format"),
                        html,
                    ),
                ])
                .into();
                assert_eq!(enter(target, &data), DROPEFFECT_COPY);
                assert_eq!(over_effect(target), DROPEFFECT_COPY);
                assert_eq!(perform_drop(target, &data), DROPEFFECT_COPY);
                let events = window_drop.poll_events();
                assert_eq!(events.drops.len(), 1);
                let text = &events.drops[0].text;
                assert!(text.seen);
                assert_eq!(text.uri_list.as_deref(), Some(uri_list));
                assert_eq!(text.download_url.as_deref(), Some(download));
                assert_eq!(text.plain.as_deref(), Some(plain));
                assert_eq!(text.html.as_deref(), Some(fragment));
                assert_eq!(
                    text.joined(),
                    format!("{uri_list}\n{download}\n{plain}\n{fragment}")
                );
                assert_eq!(
                    crate::backend::download::parse_work_reference(&text.joined()),
                    Some("RJ01717220".to_owned())
                );
                assert!(!text.joined().contains("evil.test"));
                assert!(!text.joined().contains("SourceURL"));
                eprintln!(
                    "[ole-integration] registered text/uri-list + DownloadURL + CF_UNICODETEXT + real CF_HTML fragment decoded in Tauri order; SourceURL metadata not exposed"
                );
            }

            {
                let target = window_drop.target_for_test().expect("registered target");
                let local = r"C:\Music\relief\scene.flac";
                let data: IDataObject = FixtureDataObject::new(vec![
                    (CF_UNICODETEXT.0, utf16_plain("")),
                    (CF_HDROP.0, hdrop_bytes(&[local])),
                ])
                .into();
                assert_eq!(enter(target, &data), DROPEFFECT_COPY);
                assert_eq!(perform_drop(target, &data), DROPEFFECT_COPY);
                let events = window_drop.poll_events();
                assert_eq!(events.drops.len(), 1);
                let dropped = &events.drops[0];
                assert!(dropped.text.seen && dropped.text.joined().is_empty());
                assert_eq!(dropped.files, vec![PathBuf::from(local)]);
                assert!(dropped.can_carry_link());
                eprintln!(
                    "[ole-integration] an offered but empty CF_UNICODETEXT still sets text.seen; accompanying CF_HDROP remains available to the legacy text-first policy"
                );
            }

            window_drop.shutdown();
            assert!(window_drop.target_for_test().is_none());
            unsafe { RegisterDragDrop(window.0, &dummy) }.expect("shutdown revoked our target");
            eprintln!(
                "[ole-integration] after WindowDrop::shutdown, registering the dummy target succeeds (our target was revoked)"
            );

            let second = WindowDrop::install(window.0 .0 as isize, None)
                .expect("replace dummy with a second WindowDrop");
            drop(second);
            unsafe { RegisterDragDrop(window.0, &dummy) }
                .expect("Drop for WindowDrop revoked its target");
            eprintln!(
                "[ole-integration] after WindowDrop::drop, registering the dummy target succeeds again"
            );
            eprintln!("[ole-integration] PASS");
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;

    /// Non-Windows builds keep the same interface but do not register a
    /// platform drop target. The native product ships for Windows.
    #[derive(Default)]
    pub(crate) struct WindowDrop;

    impl WindowDrop {
        pub(crate) fn install(
            _hwnd_raw: isize,
            _wake: Option<egui::Context>,
        ) -> Result<Self, String> {
            Ok(Self)
        }

        pub(crate) fn poll_events(&self) -> DropEvents {
            DropEvents::default()
        }

        pub(crate) fn clear_transient(&self) {}

        pub(crate) fn shutdown(&mut self) {}
    }
}

pub(crate) use win::WindowDrop;

#[cfg(test)]
mod tests {
    use super::*;

    fn cf_html(fragment: &str, source_url: &str) -> Vec<u8> {
        let prefix = "<html><body>\r\n<!--StartFragment-->";
        let suffix = "<!--EndFragment-->\r\n</body></html>";
        let header = |start_html: usize,
                      end_html: usize,
                      start_fragment: usize,
                      end_fragment: usize| {
            format!(
                "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\nSourceURL:{source_url}\r\n\r\n"
            )
        };
        let header_len = header(0, 0, 0, 0).len();
        let start_fragment = header_len + prefix.len();
        let end_fragment = start_fragment + fragment.len();
        let end_html = end_fragment + suffix.len();
        let header = header(header_len, end_html, start_fragment, end_fragment);
        assert_eq!(header.len(), header_len);
        let mut raw = header.into_bytes();
        raw.extend_from_slice(prefix.as_bytes());
        raw.extend_from_slice(fragment.as_bytes());
        raw.extend_from_slice(suffix.as_bytes());
        raw
    }

    #[test]
    fn old_text_order_is_kept_and_whitespace_is_not_silently_dropped() {
        let text = DroppedText {
            seen: true,
            uri_list: Some("https://asmr.one/work/RJ01717220".into()),
            download_url: None,
            plain: Some(" ".into()),
            html: Some("<a href='https://asmr.one/work/RJ01717220'>x</a>".into()),
        };
        assert_eq!(
            text.joined(),
            "https://asmr.one/work/RJ01717220\n \n<a href='https://asmr.one/work/RJ01717220'>x</a>"
        );
        assert_eq!(
            DroppedText {
                seen: true,
                ..Default::default()
            }
            .joined(),
            ""
        );
        assert!(!OleDrop::default().can_carry_link());
        assert!(OleDrop {
            text: DroppedText {
                seen: true,
                ..Default::default()
            },
            files: Vec::new()
        }
        .can_carry_link());
    }

    #[test]
    fn unicode_text_stops_at_nul_and_tolerates_truncation() {
        let text = "https://asmr.one/work/RJ01717220";
        let mut bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        bytes.extend_from_slice(&[0, 0, b'x', 0]);
        bytes.push(0x7f);
        assert_eq!(decode_unicode(&bytes), text);
        assert_eq!(decode_unicode(&[]), "");
        assert_eq!(decode_unicode(&[0x41, 0x00, 0x42]), "A");
    }

    #[test]
    fn registered_formats_handle_utf8_bom_and_both_utf16_orders() {
        let text = "https://asmr.one/work/RJ01717220 汉字";
        let mut utf16le = vec![0xFF, 0xFE];
        utf16le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_8bit_text(&utf16le), text);
        let mut utf16be = vec![0xFE, 0xFF];
        utf16be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_8bit_text(&utf16be), text);
        let mut utf8bom = vec![0xEF, 0xBB, 0xBF];
        utf8bom.extend_from_slice(text.as_bytes());
        assert_eq!(decode_8bit_text(&utf8bom), text);
        assert_eq!(decode_8bit_text(text.as_bytes()), text);
        let mut bare_utf16le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        bare_utf16le.push(0);
        assert_eq!(decode_8bit_text(&bare_utf16le), text);
        let bare_utf16be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_8bit_text(&bare_utf16be), text);
    }

    #[test]
    fn cf_html_uses_only_the_fragment_and_never_its_header_metadata() {
        let fragment = "<a href=\"https://asmr.one/work/RJ01717220?from=drop\">作品</a>";
        let raw = cf_html(fragment, "https://asmr.one/work/RJ01717220");
        assert_eq!(decode_html_bytes(&raw), fragment);
        assert_eq!(
            crate::backend::download::parse_work_reference(&decode_html_bytes(&raw)),
            Some("RJ01717220".to_owned())
        );

        // The header carries a work URL as SourceURL while the actual fragment
        // carries no link. It must not become an accepted drop source.
        let raw = cf_html("<p>没有链接</p>", "https://asmr.one/work/RJ01717220");
        let decoded = decode_html_bytes(&raw);
        assert_eq!(decoded, "<p>没有链接</p>");
        assert!(crate::backend::download::parse_work_reference(&decoded).is_none());
        assert!(String::from_utf8_lossy(&raw).contains("SourceURL:https://asmr.one/work/"));
    }

    #[test]
    fn malformed_cf_html_falls_back_outside_the_header_and_raw_html_is_unchanged() {
        let html = "<html><body><a href=\"https://asmr.one/work/RJ01717220\">x</a></body></html>";
        let mut invalid = format!(
            "Version:0.9\r\nStartHTML:999999\r\nEndHTML:999999\r\nStartFragment:999999\r\nEndFragment:999999\r\nSourceURL:https://asmr.one/work/RJ11111111\r\n\r\n{html}"
        )
        .into_bytes();
        let decoded = decode_html_bytes(&invalid);
        assert_eq!(decoded, html, "invalid offsets fall back after the header");
        assert!(!decoded.contains("SourceURL"));

        let no_terminator =
            b"Version:0.9\r\nStartHTML:0000000000\r\nSourceURL:https://asmr.one/work/RJ01717220";
        assert_eq!(decode_html_bytes(no_terminator), "");
        assert_eq!(decode_html_bytes(html.as_bytes()), html);

        // Do not let a stray trailing NUL affect the body.
        invalid.extend_from_slice(&[0, 0]);
        assert_eq!(decode_html_bytes(&invalid), html);
    }

    #[test]
    fn cf_html_tolerates_a_utf8_bom_without_exposing_the_header() {
        let fragment = "<a href=\"https://asmr.one/work/RJ01717220\">x</a>";
        let raw = cf_html(fragment, "https://example.test/not-a-work");
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(&raw);
        let decoded = decode_html_bytes(&with_bom);
        assert_eq!(decoded, fragment);
        assert!(!decoded.contains("SourceURL"));
    }

    #[test]
    fn arbitrary_text_and_foreign_hosts_stay_rejected_by_the_shared_parser() {
        for rejected in [
            "just some text",
            "asmr.one/work/RJ01717220 without a scheme",
            "https://example.test/work/RJ01717220",
            "https://asmr.one/artist/RJ01717220",
            "RJ",
            "prefix RJ01717220",
        ] {
            assert!(
                crate::backend::download::parse_work_reference(rejected).is_none(),
                "should not accept {rejected:?}"
            );
        }
        for accepted in [
            "RJ01717220",
            " rj1717220 ",
            "https://asmr.one/work/RJ01717220",
            "https://asmr.one/work/RJ01717220?from=drop",
        ] {
            assert!(
                crate::backend::download::parse_work_reference(accepted).is_some(),
                "shared parser should accept {accepted:?}"
            );
        }
    }
}
