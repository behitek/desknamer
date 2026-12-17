//! Runtime bindings for macOS Spaces.
//!
//! **Why dlsym instead of link-time `extern`:** the private CGS/SkyLight
//! symbols (`SLSCopyManagedDisplaySpaces`, `CGSManagedDisplaySetCurrentSpace`,
//! …) are not in any public framework's export table on modern macOS —
//! link-time declarations fail with "Undefined symbols". The pattern used by
//! WhichSpace, Hammerspoon, yabai and others is
//! `dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight")`
//! + `dlsym`, degrading gracefully if Apple ever removes them.
//!
//! Trust story (same as SpaceNamer's): no TCC permission, nothing injected,
//! SIP untouched — these are read/switch calls into the window server, not
//! code injection.
//!
//! CoreFoundation functions, by contrast, are public and stable, so they are
//! declared directly and used for CFArray/CFString/CFNumber handling.

#![allow(dead_code)]

use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

use serde_json::{Map, Value};

pub type CFTypeRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFTypeID = usize;
pub type CFIndex = isize;

pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
/// `kCFNumberFloat64Type` — CFNumberGetValue converts any numeric type to f64.
pub const K_CF_NUMBER_FLOAT64_TYPE: i32 = 6;

// ---------------------------------------------------------------------------
// CoreFoundation (public, linkable)
// ---------------------------------------------------------------------------

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFGetTypeID(tp: CFTypeRef) -> CFTypeID;
    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(boolean: CFTypeRef) -> bool;

    pub fn CFArrayGetCount(arr: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: CFIndex) -> CFTypeRef;

    pub fn CFDictionaryGetCount(dict: CFDictionaryRef) -> CFIndex;
    pub fn CFDictionaryGetKeysAndValues(
        dict: CFDictionaryRef,
        keys: *mut CFTypeRef,
        values: *mut CFTypeRef,
    );

    pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    pub fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, size: CFIndex, encoding: u32) -> bool;
    pub fn CFStringCreateWithCString(alloc: *const c_void, cstr: *const c_char, encoding: u32) -> CFStringRef;

    pub fn CFNumberGetValue(num: CFNumberRef, ty: i32, value: *mut c_void) -> bool;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
}

// ---------------------------------------------------------------------------
// CF → serde_json conversion
// ---------------------------------------------------------------------------

/// Convert any CF type to a JSON value. Strings/numbers/bools/arrays/dicts
/// are handled; anything else becomes `Value::Null`.
///
/// # Safety
/// `tp` must be a valid, non-null CF reference owned by the caller.
pub unsafe fn cf_to_json(tp: CFTypeRef) -> Value {
    if tp.is_null() {
        return Value::Null;
    }
    let type_id = CFGetTypeID(tp);
    if type_id == CFArrayGetTypeID() {
        let count = CFArrayGetCount(tp as CFArrayRef);
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for i in 0..count {
            out.push(cf_to_json(CFArrayGetValueAtIndex(tp as CFArrayRef, i)));
        }
        return Value::Array(out);
    }
    if type_id == CFDictionaryGetTypeID() {
        let dict = tp as CFDictionaryRef;
        let count = CFDictionaryGetCount(dict).max(0) as usize;
        let mut keys: Vec<CFTypeRef> = vec![std::ptr::null(); count];
        let mut vals: Vec<CFTypeRef> = vec![std::ptr::null(); count];
        if count > 0 {
            CFDictionaryGetKeysAndValues(dict, keys.as_mut_ptr(), vals.as_mut_ptr());
        }
        let mut map = Map::new();
        for (k, v) in keys.into_iter().zip(vals) {
            if k.is_null() {
                continue;
            }
            if CFGetTypeID(k) == CFStringGetTypeID() {
                if let Some(s) = cf_string_to_string(k) {
                    map.insert(s, cf_to_json(v));
                }
            }
        }
        return Value::Object(map);
    }
    if type_id == CFStringGetTypeID() {
        return cf_string_to_string(tp)
            .map(Value::String)
            .unwrap_or(Value::Null);
    }
    if type_id == CFNumberGetTypeID() {
        let mut f: f64 = 0.0;
        if CFNumberGetValue(tp as CFNumberRef, K_CF_NUMBER_FLOAT64_TYPE, &mut f as *mut _ as *mut c_void) {
            return serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null);
        }
        return Value::Null;
    }
    if type_id == CFBooleanGetTypeID() {
        return Value::Bool(CFBooleanGetValue(tp));
    }
    Value::Null
}

/// UTF-8 string from a CFStringRef (stack buffer for the common short case).
///
/// # Safety
/// `s` must be a valid non-null CFStringRef.
pub unsafe fn cf_string_to_string(s: CFTypeRef) -> Option<String> {
    if s.is_null() || CFGetTypeID(s) != CFStringGetTypeID() {
        return None;
    }
    let sr = s as CFStringRef;
    let len = CFStringGetLength(sr); // UTF-16 length
    let buf_size = (len * 4 + 1).max(16);
    let mut stack_buf = vec![0i8; buf_size as usize];
    let ok = CFStringGetCString(sr, stack_buf.as_mut_ptr(), buf_size, K_CF_STRING_ENCODING_UTF8);
    if ok {
        let bytes: Vec<u8> = stack_buf.iter().take_while(|&&b| b != 0).map(|&b| b as u8).collect();
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    None
}

/// Create a CFStringRef from a Rust string (caller must CFRelease when done).
///
/// # Safety
/// Returns null on failure; caller must not pass null to CF APIs.
pub unsafe fn string_to_cf(s: &str) -> CFStringRef {
    let cstr = std::ffi::CString::new(s).unwrap_or_default();
    CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
}

// ---------------------------------------------------------------------------
// SkyLight/CGS private symbols — resolved at runtime via dlopen/dlsym
// ---------------------------------------------------------------------------

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: i32 = 0x1;

const SKYLIGHT: &[u8] = b"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight\0";
const COREGRAPHICS: &[u8] = b"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics\0";

pub type MainConnectionFn = unsafe extern "C" fn() -> i32;
/// Returns a **retained** CFArray (+1) — the caller must CFRelease it.
pub type CopyManagedDisplaySpacesFn = unsafe extern "C" fn(i32) -> CFArrayRef;
pub type SetCurrentSpaceFn = unsafe extern "C" fn(i32, CFStringRef, u64);
pub type GetCurrentSpaceFn = unsafe extern "C" fn(i32, CFStringRef) -> u64;

pub struct SkySymbols {
    pub main_connection: MainConnectionFn,
    pub copy_managed_display_spaces: CopyManagedDisplaySpacesFn,
    /// Optional: direct space switch (present on macOS 10.10 … Sequoia;
    /// reported broken on the macOS 27 beta).
    pub set_current_space: Option<SetCurrentSpaceFn>,
    /// Optional: current space id per display (robustness cross-check).
    pub get_current_space: Option<GetCurrentSpaceFn>,
}

fn dlsym_in(handle: *mut c_void, name: &[u8]) -> Option<*mut c_void> {
    if handle.is_null() {
        return None;
    }
    let mut buf = name.to_vec();
    buf.push(0);
    let ptr = unsafe { dlsym(handle, buf.as_ptr() as *const c_char) };
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
}

/// dlopen handles are raw pointers; this wrapper makes them storable in
/// `static`s (they are process-wide by definition, and all access is through
/// `OnceLock` initialisation).
struct SyncPtr(*mut c_void);
unsafe impl Send for SyncPtr {}
unsafe impl Sync for SyncPtr {}

fn find_sky(name: &[u8]) -> Option<*mut c_void> {
    // SkyLight first (modern home of these symbols), then CoreGraphics
    // (where the legacy `_CGSManagedDisplay*` names lived on older macOS).
    static SKY: OnceLock<SyncPtr> = OnceLock::new();
    static CG: OnceLock<SyncPtr> = OnceLock::new();
    let sky = SKY
        .get_or_init(|| SyncPtr(unsafe { dlopen(SKYLIGHT.as_ptr() as *const c_char, RTLD_LAZY) }))
        .0;
    let cg = CG
        .get_or_init(|| SyncPtr(unsafe { dlopen(COREGRAPHICS.as_ptr() as *const c_char, RTLD_LAZY) }))
        .0;
    dlsym_in(sky, name).or_else(|| dlsym_in(cg, name))
}

/// Resolve the private Space symbols once. `None` when unavailable (e.g. a
/// future macOS removes them) — callers degrade gracefully.
pub fn symbols() -> Option<&'static SkySymbols> {
    static SYMBOLS: OnceLock<Option<SkySymbols>> = OnceLock::new();
    SYMBOLS
        .get_or_init(|| {
            let main = find_sky(b"CGSMainConnectionID")?;
            let copy = find_sky(b"SLSCopyManagedDisplaySpaces")
                .or_else(|| find_sky(b"CGSCopyManagedDisplaySpaces"))?;
            let set = find_sky(b"CGSManagedDisplaySetCurrentSpace")
                .or_else(|| find_sky(b"_CGSManagedDisplaySetCurrentSpace"));
            let get = find_sky(b"CGSManagedDisplayGetCurrentSpace");
            Some(SkySymbols {
                main_connection: unsafe { std::mem::transmute::<*mut c_void, MainConnectionFn>(main) },
                copy_managed_display_spaces: unsafe {
                    std::mem::transmute::<*mut c_void, CopyManagedDisplaySpacesFn>(copy)
                },
                set_current_space: set
                    .map(|p| unsafe { std::mem::transmute::<*mut c_void, SetCurrentSpaceFn>(p) }),
                get_current_space: get
                    .map(|p| unsafe { std::mem::transmute::<*mut c_void, GetCurrentSpaceFn>(p) }),
            })
        })
        .as_ref()
}

/// Human-readable report of which symbols resolved (for `desknamer doctor`).
pub fn symbols_report() -> String {
    match symbols() {
        Some(s) => format!(
            "SkyLight/CGS: connection ✓, spaces ✓, switch {}{}",
            if s.set_current_space.is_some() { "✓" } else { "✗" },
            if s.get_current_space.is_some() { ", current-space ✓" } else { "" }
        ),
        None => "SkyLight/CGS: symbols unavailable (macOS removed them? — desktop switching disabled)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The CF machinery itself only runs on macOS; the shape parsing that
    // matters is fixture-tested in macos_spaces_parse.rs (runs everywhere).
    #[test]
    #[cfg(target_os = "macos")]
    fn smoke() {
        unsafe {
            let s = string_to_cf("héllo");
            assert!(!s.is_null());
            let json = cf_to_json(s);
            assert_eq!(json, serde_json::json!("héllo"));
            CFRetain(s);
            CFRelease(s);
        }
    }
}
