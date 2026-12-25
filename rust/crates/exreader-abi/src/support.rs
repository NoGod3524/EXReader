// SPDX-License-Identifier: MIT
//! Shared call boundary, checked views and allocation ownership.
use crate::raw::*;
use exreader_core::error::{Control, Error, Format, Limits, Result, Stage, Status};
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

fn guarded<T>(call: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(call))
        .unwrap_or_else(|_| Err(Error::format("Rust SDK operation panicked")))
}

pub(crate) fn value<T>(fallback: T, call: impl FnOnce() -> Result<T>) -> T {
    guarded(call).unwrap_or(fallback)
}

/// The optional error slot may be uninitialized on entry.
pub(crate) unsafe fn status(
    error: *mut exr_error,
    call: impl FnOnce() -> Result<()>,
) -> exr_status {
    // SAFETY: pass the same error slot to the guarded status writer.
    unsafe { status_message(error, || call().map(|()| String::new())) }
}
pub(crate) unsafe fn status_message(
    error: *mut exr_error,
    call: impl FnOnce() -> Result<String>,
) -> exr_status {
    let result = guarded(call);
    let code = result
        .as_ref()
        .err()
        .map_or(EXR_OK, |e| e.status as exr_status);
    if !error.is_null() && error.is_aligned() {
        let message = result
            .map_or_else(
                |e| e.to_abi_message(),
                |m| Error::new(Status::Ok, m).to_abi_message(),
            )
            .map(|v| v as c_char);
        // SAFETY: the entry point contract supplies a writable error slot.
        unsafe { error.write(exr_error { code, message }) };
    }
    code
}

pub(crate) fn callback(code: exr_status, error: &exr_error) -> Result<()> {
    let status = match if code == EXR_OK { error.code } else { code } {
        EXR_OK => return Ok(()),
        EXR_ARGUMENT => Status::Argument,
        EXR_MEMORY => Status::Memory,
        EXR_IO => Status::Io,
        EXR_ENCODING => Status::Encoding,
        EXR_FORMAT => Status::Format,
        EXR_LIMIT => Status::Limit,
        EXR_DATABASE => Status::Database,
        EXR_FONT => Status::Font,
        EXR_CANCELLED => Status::Cancelled,
        EXR_PASSWORD => Status::Password,
        EXR_UNSUPPORTED => Status::Unsupported,
        EXR_NO_TEXT_LAYER => Status::NoTextLayer,
        EXR_NO_TEXT_AT_POINT => Status::NoTextAtPoint,
        EXR_DRM_PASSPHRASE_REQUIRED => Status::DrmPassphraseRequired,
        EXR_DRM_PASSPHRASE_INCORRECT => Status::DrmPassphraseIncorrect,
        EXR_DRM_LICENSE_EXPIRED => Status::DrmLicenseExpired,
        EXR_DRM_UNSUPPORTED => Status::DrmUnsupported,
        EXR_DRM_LICENSE_INVALID => Status::DrmLicenseInvalid,
        _ => Status::Io,
    };
    let bytes = error.message.map(|v| v as u8);
    let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Err(Error::new(
        status,
        if n == 0 {
            "Host callback failed".to_owned()
        } else {
            String::from_utf8_lossy(&bytes[..n]).into_owned()
        },
    ))
}

pub(crate) fn format_of(format: exr_format) -> Result<Format> {
    Ok(match format {
        EXR_CUSTOM => Format::Custom,
        EXR_TXT => Format::Txt,
        EXR_HTML => Format::Html,
        EXR_FB2 => Format::Fb2,
        EXR_EPUB => Format::Epub,
        EXR_DOCX => Format::Docx,
        EXR_RTF => Format::Rtf,
        EXR_MOBI => Format::Mobi,
        EXR_PDF => Format::Pdf,
        EXR_CBZ => Format::Cbz,
        EXR_PPT => Format::Ppt,
        EXR_PPTX => Format::Pptx,
        EXR_EPUB_TEXT => Format::EpubText,
        _ => return Err(Error::argument("Unknown document format")),
    })
}

pub(crate) unsafe fn input<'a, T>(p: *const T) -> Result<&'a T> {
    if p.is_null() || !p.is_aligned() {
        return Err(Error::argument("Invalid input pointer"));
    }
    // SAFETY: caller guarantees the input object remains initialized and live.
    Ok(unsafe { &*p })
}

pub(crate) unsafe fn slice<'a, T>(p: *const T, len: usize, max: usize) -> Result<&'a [T]> {
    if len > max || len > isize::MAX as usize / size_of::<T>().max(1) {
        return Err(Error::limit("Input array exceeds limit"));
    }
    if len == 0 {
        return Ok(&[]);
    }
    if p.is_null() || !p.is_aligned() {
        return Err(Error::argument("Invalid input array"));
    }
    // SAFETY: caller guarantees len readable elements. Length was bounded above.
    Ok(unsafe { std::slice::from_raw_parts(p, len) })
}
pub(crate) unsafe fn bytes<'a>(p: *const c_void, len: usize) -> Result<&'a [u8]> {
    // SAFETY: the caller provides the declared readable range.
    unsafe { slice(p.cast::<u8>(), len, Limits::MAX_INPUT as usize) }
}

pub(crate) unsafe fn string<'a>(p: *const c_char) -> Result<&'a str> {
    if p.is_null() {
        return Err(Error::argument("Missing UTF-8 string"));
    }
    // SAFETY: public C strings must remain readable through the NUL terminator.
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| Error::encoding("Invalid UTF-8 string"))
}
pub(crate) unsafe fn optional<'a>(p: *const c_char) -> Result<Option<&'a str>> {
    if p.is_null() {
        Ok(None)
    } else {
        // SAFETY: a non-null argument is a C string.
        unsafe { string(p) }.map(Some)
    }
}
pub(crate) unsafe fn text<'a>(p: *const c_char, len: usize, limit: usize) -> Result<&'a str> {
    // SAFETY: unlike string(), this range may include NUL bytes.
    std::str::from_utf8(unsafe { slice(p.cast::<u8>(), len, limit) }?)
        .map_err(|_| Error::encoding("Invalid UTF-8 text"))
}

/// Initialize before borrowing, including on all error paths.
pub(crate) unsafe fn output<'a, T: Default>(p: *mut T) -> Result<&'a mut T> {
    if p.is_null() || !p.is_aligned() {
        return Err(Error::argument("Invalid output pointer"));
    }
    // SAFETY: outputs are exclusive, writable and may initially be uninitialized.
    unsafe {
        p.write(T::default());
        Ok(&mut *p)
    }
}
pub(crate) unsafe fn sized_output<'a, T: Default>(p: *mut T) -> Result<&'a mut T> {
    // SAFETY: versioned outputs start with initialized struct_size. Other
    // fields may be uninitialized and must not be read.
    unsafe {
        if *input(p.cast::<usize>())? != size_of::<T>() {
            return Err(Error::argument("Unexpected output struct_size"));
        }
        output(p)
    }
}
pub(crate) unsafe fn set<T>(p: *mut T, value: T) {
    if !p.is_null() && p.is_aligned() {
        // SAFETY: optional output is writable when supplied.
        unsafe { p.write(value) };
    }
}
pub(crate) unsafe fn pair<'a, T>(
    p: *mut *mut T,
    n: *mut usize,
) -> Result<(&'a mut *mut T, &'a mut usize)> {
    // SAFETY: both output slots are exclusive and non-overlapping.
    let (ptr, len) = unsafe { (output(p), output(n)) };
    Ok((ptr?, len?))
}
pub(crate) unsafe fn controlled<T>(
    p: *const exr_control,
    call: impl FnOnce(Option<&Control<'_>>) -> Result<T>,
) -> Result<T> {
    // SAFETY: the callback descriptor remains live for the synchronous operation.
    unsafe {
        with_control(p, |c| {
            exreader_core::error::check_cancelled(c)?;
            call(c)
        })
    }
}

/// Adapt a host control for operations that already poll at entry.
pub(crate) unsafe fn with_control<T>(
    p: *const exr_control,
    call: impl FnOnce(Option<&Control<'_>>) -> Result<T>,
) -> Result<T> {
    if p.is_null() {
        return call(None);
    }
    // SAFETY: callbacks and context are valid for this synchronous call.
    let c = unsafe { *input(p)? };
    let cancel = || {
        c.cancelled.is_some_and(|f| {
            // SAFETY: callback invocation is synchronous on the calling thread.
            unsafe { f(c.context) != 0 }
        })
    };
    let progress = |stage: Stage, done, total| {
        if let Some(f) = c.progress {
            // SAFETY: callback invocation is synchronous on the calling thread.
            unsafe { f(c.context, stage as exr_stage, done, total) };
        }
    };
    let ctrl = Control {
        cancelled: c.cancelled.map(|_| &cancel as &dyn Fn() -> bool),
        progress: c.progress.map(|_| &progress as &dyn Fn(Stage, u64, u64)),
    };
    call(Some(&ctrl))
}

/// Stable allocation group. Every inner vector is moved in once and is never
/// resized again. Borrowed groups live in the corresponding handle. Owned
/// groups are removed from the registry by their public root address.
#[derive(Default)]
pub(crate) struct Arena {
    storage: Vec<Box<dyn Any>>,
    size: usize,
}
// SAFETY: private storage accepts only Vec<T: Copy> via slice(). It owns all
// element storage and never accesses elements after publication. Dropping on
// another thread only deallocates vectors; no foreign pointee is accessed.
unsafe impl Send for Arena {}
static ALLOCATIONS: LazyLock<Mutex<HashMap<usize, Arena>>> = LazyLock::new(Mutex::default);
impl Arena {
    pub(crate) fn slice<T: Copy + 'static>(&mut self, mut values: Vec<T>) -> *mut T {
        if values.is_empty() {
            return null_mut();
        }
        let ptr = values.as_mut_ptr();
        self.size = self.size.saturating_add(values.capacity() * size_of::<T>());
        self.storage.push(Box::new(values));
        ptr
    }
    pub(crate) fn string(&mut self, text: &str) -> *mut c_char {
        let mut buf = Vec::with_capacity(text.len() + 1);
        buf.extend_from_slice(text.as_bytes());
        buf.push(0);
        self.slice(buf).cast()
    }
    pub(crate) fn optional(&mut self, text: Option<&str>) -> *mut c_char {
        text.map_or(null_mut(), |s| self.string(s))
    }
    pub(crate) fn size(&self) -> usize {
        self.size + self.storage.capacity() * size_of::<Box<dyn Any>>()
    }
    pub(crate) fn publish<T>(self, root: *mut T) -> *mut T {
        if !root.is_null() {
            ALLOCATIONS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(root.addr(), self);
        }
        root
    }
}
pub(crate) fn release<T>(root: *const T) {
    if !root.is_null() {
        ALLOCATIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&root.addr());
    }
}
pub(crate) fn owned_string(s: &str) -> *mut c_char {
    let mut a = Arena::default();
    let p = a.string(s);
    a.publish(p)
}
pub(crate) fn owned_slice<T: Copy + 'static>(items: Vec<T>) -> *mut T {
    let mut a = Arena::default();
    let p = a.slice(items);
    a.publish(p)
}
pub(crate) fn array_ptr<T>(items: &[T]) -> *const T {
    if items.is_empty() {
        std::ptr::null()
    } else {
        items.as_ptr()
    }
}

/// Each opaque C type has exactly one Rust representation across all modules.
pub(crate) trait Handle: 'static {
    type Data: 'static;
}
static HANDLES: LazyLock<Mutex<HashMap<usize, TypeId>>> = LazyLock::new(Mutex::default);
pub(crate) fn give<H: Handle>(value: H::Data) -> *mut H {
    let p = Box::into_raw(Box::new(value)).cast::<H>();
    HANDLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(p.addr(), TypeId::of::<H>());
    p
}
fn valid<H: Handle>(p: *const H) -> bool {
    !p.is_null()
        && HANDLES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&p.addr())
            == Some(&TypeId::of::<H>())
}
pub(crate) unsafe fn get<'a, H: Handle>(p: *const H) -> Result<&'a H::Data> {
    if !valid(p) {
        return Err(Error::argument("Invalid SDK handle"));
    }
    // SAFETY: the registry associates the address with this concrete Box.
    // Callers keep handles live and serialize all operations, including free.
    Ok(unsafe { &*p.cast::<H::Data>() })
}
pub(crate) unsafe fn get_mut<'a, H: Handle>(p: *mut H) -> Result<&'a mut H::Data> {
    if !valid(p) {
        return Err(Error::argument("Invalid SDK handle"));
    }
    // SAFETY: the serialized call has exclusive access to the checked handle.
    Ok(unsafe { &mut *p.cast::<H::Data>() })
}
pub(crate) unsafe fn take<H: Handle>(p: *mut H) -> Option<Box<H::Data>> {
    let mut map = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
    if map.get(&p.addr()) != Some(&TypeId::of::<H>()) {
        return None;
    }
    map.remove(&p.addr());
    drop(map);
    // SAFETY: only the unique successful removal consumes the original Box.
    Some(unsafe { Box::from_raw(p.cast::<H::Data>()) })
}

/// Read a structure starting with size_t and followed by optional appended
/// fields. Only complete fields may be nonzero. Copy padding as potentially
/// uninitialized bytes, never as an initialized Rust byte slice.
///
/// # Safety
/// The caller supplies a live C prefix, and prefix ends must be actual field
/// boundaries. T must be a repr(C) wire struct with a valid zero default.
pub(crate) unsafe fn versioned<T: Default + Copy>(p: *const T, ends: &[usize]) -> Result<T> {
    // SAFETY: struct_size is the first field for all users of this helper.
    let size = unsafe { *input(p.cast::<usize>())? };
    if size > 4096.max(size_of::<T>()) {
        return Err(Error::argument("Versioned structure too large"));
    }
    let end = ends
        .iter()
        .copied()
        .filter(|&n| n <= size)
        .max()
        .ok_or_else(|| Error::argument("Truncated structure"))?;
    let mut v = T::default();
    // SAFETY: the host guarantees a readable size-byte region. An unknown
    // extension consists only of reserved initialized bytes, required zero.
    unsafe {
        if end > size_of::<T>()
            || slice(p.cast::<u8>().add(end), size - end, 4096)?
                .iter()
                .any(|&b| b != 0)
        {
            return Err(Error::argument("Unsupported nonzero structure extension"));
        }
        std::ptr::copy_nonoverlapping(
            p.cast::<std::mem::MaybeUninit<u8>>(),
            (&raw mut v).cast(),
            end,
        );
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn containment_resets_error_and_preserves_next_operation() {
        let mut e = exr_error::default();
        // SAFETY: valid writable error output for synthetic ABI calls.
        unsafe {
            assert_eq!(status(&mut e, || panic!("test SDK unwind")), EXR_FORMAT);
            assert_eq!(e.code, EXR_FORMAT);
            assert_eq!(status(&mut e, || Ok(())), EXR_OK);
            assert!(e.message.iter().all(|&x| x == 0));
        }
    }
}
