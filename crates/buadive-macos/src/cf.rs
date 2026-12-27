//! Owned Core Foundation references and the few conversions this crate needs.
use std::ffi::{CString, c_char, c_void};

pub type CFTypeRef = *const c_void;
const UTF8: u32 = 0x0800_0100;
const SINT64: isize = 4;
const FLOAT64: isize = 6;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFTypeArrayCallBacks: c_void;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    fn CFHash(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    fn CFStringCreateWithBytes(a: CFTypeRef, b: *const u8, n: isize, enc: u32, ext: u8) -> CFTypeRef;
    fn CFStringGetLength(s: CFTypeRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(len: isize, enc: u32) -> isize;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: isize, enc: u32) -> u8;
    fn CFNumberGetValue(n: CFTypeRef, kind: isize, out: *mut c_void) -> u8;
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFArrayCreate(a: CFTypeRef, v: *const CFTypeRef, n: isize, cb: *const c_void) -> CFTypeRef;
    fn CFDictionaryGetValue(d: CFTypeRef, k: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        a: CFTypeRef, k: *const CFTypeRef, v: *const CFTypeRef, n: isize,
        kcb: *const c_void, vcb: *const c_void,
    ) -> CFTypeRef;
}

/// A retained, non-null Core Foundation object.
pub struct Cf(CFTypeRef);

// CF retain/release is atomic and the objects held here are immutable or AXUIElement tokens.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Clone for Cf {
    fn clone(&self) -> Self {
        unsafe { Self(CFRetain(self.0)) }
    }
}

impl PartialEq for Cf {
    fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) != 0 }
    }
}

impl Eq for Cf {}

impl std::hash::Hash for Cf {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_usize(unsafe { CFHash(self.0) });
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl Cf {
    /// Takes ownership of a +1 reference (Create/Copy rule).
    ///
    /// # Safety
    /// `ptr` must be null or a valid CF object the caller owns.
    pub unsafe fn owned(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    /// Retains a borrowed reference (Get rule).
    ///
    /// # Safety
    /// `ptr` must be null or a valid CF object.
    pub unsafe fn borrowed(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then(|| Self(unsafe { CFRetain(ptr) }))
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }

    pub fn string(s: &str) -> Self {
        unsafe {
            Self::owned(CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0))
                .expect("valid UTF-8 always converts to CFString")
        }
    }

    pub fn boolean(v: bool) -> Self {
        unsafe { Self::borrowed(if v { kCFBooleanTrue } else { kCFBooleanFalse }).expect("CF boolean constant") }
    }

    pub fn array(items: &[Cf]) -> Self {
        let raw: Vec<CFTypeRef> = items.iter().map(Cf::as_ptr).collect();
        unsafe {
            Self::owned(CFArrayCreate(std::ptr::null(), raw.as_ptr(), raw.len() as isize, &raw const kCFTypeArrayCallBacks))
                .expect("CFArrayCreate")
        }
    }

    pub fn type_id(&self) -> usize {
        unsafe { CFGetTypeID(self.0) }
    }

    pub fn to_text(&self) -> Option<String> {
        unsafe {
            if self.type_id() != CFStringGetTypeID() {
                return None;
            }
            let cap = CFStringGetMaximumSizeForEncoding(CFStringGetLength(self.0), UTF8) + 1;
            let mut buf = vec![0u8; cap.max(1) as usize];
            if CFStringGetCString(self.0, buf.as_mut_ptr().cast(), cap, UTF8) == 0 {
                return None;
            }
            buf.truncate(buf.iter().position(|b| *b == 0)?);
            String::from_utf8(buf).ok()
        }
    }

    pub fn to_i64(&self) -> Option<i64> {
        unsafe {
            if self.type_id() == CFBooleanGetTypeID() {
                return Some(i64::from(CFBooleanGetValue(self.0) != 0));
            }
            if self.type_id() != CFNumberGetTypeID() {
                return None;
            }
            let mut out = 0i64;
            CFNumberGetValue(self.0, SINT64, (&raw mut out).cast());
            Some(out)
        }
    }

    pub fn to_f64(&self) -> Option<f64> {
        unsafe {
            if self.type_id() != CFNumberGetTypeID() {
                return None;
            }
            let mut out = 0f64;
            CFNumberGetValue(self.0, FLOAT64, (&raw mut out).cast());
            Some(out)
        }
    }

    pub fn to_bool(&self) -> Option<bool> {
        self.to_i64().map(|v| v != 0)
    }

    pub fn items(&self) -> Vec<Cf> {
        unsafe {
            if self.type_id() != CFArrayGetTypeID() {
                return Vec::new();
            }
            (0..CFArrayGetCount(self.0))
                .filter_map(|i| Cf::borrowed(CFArrayGetValueAtIndex(self.0, i)))
                .collect()
        }
    }

    pub fn get(&self, key: &str) -> Option<Cf> {
        unsafe {
            if self.type_id() != CFDictionaryGetTypeID() {
                return None;
            }
            Cf::borrowed(CFDictionaryGetValue(self.0, Cf::string(key).as_ptr()))
        }
    }
}

pub(crate) fn prompt_options() -> Cf {
    let key = Cf::string("AXTrustedCheckOptionPrompt");
    let value = Cf::boolean(true);
    unsafe {
        Cf::owned(CFDictionaryCreate(
            std::ptr::null(), &key.as_ptr(), &value.as_ptr(), 1,
            &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks,
        ))
        .expect("CFDictionaryCreate")
    }
}

/// Looks up a symbol that Apple's current SDK headers hide but the system still ships.
pub(crate) fn symbol(name: &str) -> *mut c_void {
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    let name = CString::new(name).expect("symbol name");
    unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_arrays_and_dictionaries_round_trip() {
        assert_eq!(Cf::string("Résumé 🎨").to_text().as_deref(), Some("Résumé 🎨"));
        assert_eq!(Cf::string("").to_text().as_deref(), Some(""));
        let list = Cf::array(&[Cf::string("a"), Cf::boolean(true)]).items();
        assert_eq!((list[0].to_text(), list[1].to_bool()), (Some("a".into()), Some(true)));
        assert_eq!(prompt_options().get("AXTrustedCheckOptionPrompt").unwrap().to_bool(), Some(true));
        assert!(Cf::string("x").to_i64().is_none());
    }
}
