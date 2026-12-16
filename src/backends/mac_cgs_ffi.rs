//! Raw bindings to CoreFoundation (stable public C ABI) and the private
//! CoreGraphics Spaces (CGS) API used by every desktop-naming utility.
//!
//! All *logic* lives in `macos_cgs.rs` (pure + fixture-tested); this module
//! only moves bytes across the FFI boundary. The CF functions below are
//! public API stable since macOS 10.0; the `_CGSManagedDisplay*` symbols are
//! private-but-exported from CoreGraphics — they need no TCC permission,
//! inject nothing, and don't touch SIP (same trust story as SpaceNamer's).

#![allow(dead_code)]

use std::os::raw::{c_char, c_void};

use serde_json::{Map, Value};

pub type CFTypeRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFTypeID = usize;
pub type CFIndex = isize;
pub type CGSConnectionID = i32;
/// CGS space ids are 64-bit in modern macOS.
pub type CGSSpaceID = u64;

pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
/// `kCFNumberFloat64Type` — CFNumberGetValue converts any numeric type to f64.
pub const K_CF_NUMBER_FLOAT64_TYPE: i32 = 6;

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

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGSMainConnectionID() -> CGSConnectionID;
    /// Per-display Spaces map: array of dicts `{Display: uuid, CurrentSpace: id, Spaces: [{id,…}]}`.
    pub fn _CGSManagedDisplaySpaces(cid: CGSConnectionID) -> CFArrayRef;
    /// Move `cid`'s focus to `space` on display `display` (uuid string).
    pub fn _CGSManagedDisplaySetCurrentSpace(cid: CGSConnectionID, display: CFStringRef, space: CGSSpaceID);
}

// ---------------------------------------------------------------------------
// CF → serde_json conversion (the only "logic" here: shape extraction)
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

/// UTF-8 string from a CFStringRef (stack buffer for the common short case,
/// heap for long strings).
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

#[cfg(test)]
mod tests {
    // The CF machinery itself can only run on macOS; the conversion logic
    // that matters (shape parsing) is fixture-tested in macos_cgs.rs.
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
