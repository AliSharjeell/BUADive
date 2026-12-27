//! Minimal Objective-C messaging for the few AppKit calls this crate makes.
use std::ffi::{CString, c_char, c_void};

pub type Id = *mut c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Id;
    pub fn objc_msgSend();
    pub fn objc_autoreleasePoolPush() -> *mut c_void;
    pub fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, sel: Id, imp: *const c_void, types: *const c_char) -> i8;
}

fn c(name: &str) -> CString {
    CString::new(name).expect("name without NUL")
}

pub fn class(name: &str) -> Id {
    unsafe { objc_getClass(c(name).as_ptr()) }
}

pub fn sel(name: &str) -> Id {
    unsafe { sel_registerName(c(name).as_ptr()) }
}

/// Sends a message: `send!(obj, "sel:" => Ret, value: Type)`. Struct returns are only used where
/// they fit in registers, so the plain entry point is correct on every architecture.
macro_rules! send {
    ($obj:expr, $sel:literal => $ret:ty $(, $arg:expr => $ty:ty)*) => {{
        let f: unsafe extern "C" fn($crate::objc::Id, $crate::objc::Id $(, $ty)*) -> $ret =
            std::mem::transmute($crate::objc::objc_msgSend as *const ());
        f($obj, $crate::objc::sel($sel) $(, $arg)*)
    }};
}
pub(crate) use send;

/// Registers a subclass once. Methods are `(selector, implementation, type encoding)`.
///
/// # Safety
/// Every implementation must match its type encoding.
pub unsafe fn subclass(parent: &str, name: &str, methods: &[(&str, *const c_void, &str)]) -> Id {
    unsafe {
        let existing = class(name);
        if !existing.is_null() {
            return existing;
        }
        let made = objc_allocateClassPair(class(parent), c(name).as_ptr(), 0);
        for (name, imp, types) in methods {
            class_addMethod(made, sel(name), *imp, c(types).as_ptr());
        }
        objc_registerClassPair(made);
        made
    }
}
