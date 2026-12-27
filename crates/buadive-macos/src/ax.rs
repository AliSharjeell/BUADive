//! Accessibility elements.
use crate::cf::{CFTypeRef, Cf, symbol};
use crate::{CGPoint, CGRect, CGSize};
use std::ffi::c_void;

const CG_POINT: u32 = 1;
const CG_SIZE: u32 = 2;
pub const CANNOT_COMPLETE: i32 = -25204;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(e: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(e: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(e: CFTypeRef, name: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(e: CFTypeRef, names: CFTypeRef, opts: u32, out: *mut CFTypeRef) -> i32;
    fn AXUIElementCopyActionNames(e: CFTypeRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementIsAttributeSettable(e: CFTypeRef, name: CFTypeRef, out: *mut u8) -> i32;
    fn AXUIElementSetAttributeValue(e: CFTypeRef, name: CFTypeRef, value: CFTypeRef) -> i32;
    fn AXUIElementPerformAction(e: CFTypeRef, name: CFTypeRef) -> i32;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(v: CFTypeRef) -> u32;
    fn AXValueGetValue(v: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
}

/// Two values are equal when they refer to the same on-screen element.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Element(Cf);

/// Attribute names converted once so a tree walk does not rebuild them for every element.
pub struct AttributeSet(Cf);

impl AttributeSet {
    pub fn new(names: &[&str]) -> Self {
        Self(Cf::array(&names.iter().map(|n| Cf::string(n)).collect::<Vec<_>>()))
    }
}

impl Element {
    pub fn application(pid: i32) -> Self {
        let app = unsafe { Self(Cf::owned(AXUIElementCreateApplication(pid)).expect("AX application element")) };
        // Bound every request so a hung app cannot stall the agent.
        app.set_timeout(0.6);
        app
    }

    /// Process ID of the app with keyboard focus.
    pub fn focused_pid() -> Option<i32> {
        let system = unsafe { Self(Cf::owned(AXUIElementCreateSystemWide())?) };
        system.set_timeout(0.6);
        system.element("AXFocusedApplication")?.pid()
    }

    pub fn from_cf(value: Cf) -> Option<Self> {
        (value.type_id() == unsafe { AXUIElementGetTypeID() }).then_some(Self(value))
    }

    pub fn set_timeout(&self, seconds: f32) {
        unsafe { AXUIElementSetMessagingTimeout(self.0.as_ptr(), seconds) };
    }

    pub fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(self.0.as_ptr(), &mut pid) } == 0).then_some(pid)
    }

    /// Core Graphics window number backing an AXWindow.
    pub fn window_id(&self) -> Option<u32> {
        type GetWindow = unsafe extern "C" fn(CFTypeRef, *mut u32) -> i32;
        static SYMBOL: std::sync::OnceLock<Option<GetWindow>> = std::sync::OnceLock::new();
        let get = (*SYMBOL.get_or_init(|| {
            let p = symbol("_AXUIElementGetWindow");
            (!p.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, GetWindow>(p) })
        }))?;
        let mut id = 0;
        (unsafe { get(self.0.as_ptr(), &mut id) } == 0 && id != 0).then_some(id)
    }

    pub fn attr(&self, name: &str) -> Option<Cf> {
        let mut out = std::ptr::null();
        unsafe {
            let err = AXUIElementCopyAttributeValue(self.0.as_ptr(), Cf::string(name).as_ptr(), &mut out);
            if err == 0 { Cf::owned(out) } else { None }
        }
    }

    /// One round trip for many attributes. Missing values come back as `None`.
    pub fn attrs(&self, names: &AttributeSet) -> Vec<Option<Cf>> {
        let mut out = std::ptr::null();
        let list = unsafe {
            if AXUIElementCopyMultipleAttributeValues(self.0.as_ptr(), names.0.as_ptr(), 0, &mut out) != 0 {
                return Vec::new();
            }
            Cf::owned(out)
        };
        let Some(list) = list else { return Vec::new() };
        list.items().into_iter().map(|v| (!is_error_value(&v)).then_some(v)).collect()
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.attr(name)?.to_text()
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name)?.to_bool()
    }

    pub fn element(&self, name: &str) -> Option<Element> {
        Self::from_cf(self.attr(name)?)
    }

    pub fn elements(&self, name: &str) -> Vec<Element> {
        self.attr(name).map(|v| elements_of(&v)).unwrap_or_default()
    }

    pub fn frame(&self) -> Option<CGRect> {
        Some(CGRect { origin: to_point(&self.attr("AXPosition")?)?, size: to_size(&self.attr("AXSize")?)? })
    }

    pub fn actions(&self) -> Vec<String> {
        let mut out = std::ptr::null();
        let list = unsafe {
            if AXUIElementCopyActionNames(self.0.as_ptr(), &mut out) != 0 {
                return Vec::new();
            }
            Cf::owned(out)
        };
        list.map(|l| l.items().iter().filter_map(Cf::to_text).collect()).unwrap_or_default()
    }

    pub fn is_settable(&self, name: &str) -> bool {
        let mut out = 0;
        unsafe { AXUIElementIsAttributeSettable(self.0.as_ptr(), Cf::string(name).as_ptr(), &mut out) == 0 && out != 0 }
    }

    /// Returns the AXError code, 0 on success.
    pub fn set(&self, name: &str, value: &Cf) -> i32 {
        unsafe { AXUIElementSetAttributeValue(self.0.as_ptr(), Cf::string(name).as_ptr(), value.as_ptr()) }
    }

    pub fn set_frame(&self, rect: CGRect) -> bool {
        let value = |kind, ptr| unsafe { Cf::owned(AXValueCreate(kind, ptr)) };
        let (Some(pos), Some(size)) = (
            value(CG_POINT, (&raw const rect.origin).cast()),
            value(CG_SIZE, (&raw const rect.size).cast()),
        ) else { return false };
        self.set("AXPosition", &pos) == 0 && self.set("AXSize", &size) == 0
    }

    /// Returns the AXError code, 0 on success.
    pub fn perform(&self, action: &str) -> i32 {
        unsafe { AXUIElementPerformAction(self.0.as_ptr(), Cf::string(action).as_ptr()) }
    }
}

pub fn elements_of(value: &Cf) -> Vec<Element> {
    value.items().into_iter().filter_map(Element::from_cf).collect()
}

fn is_error_value(value: &Cf) -> bool {
    const AX_ERROR: u32 = 5;
    unsafe { value.type_id() == AXValueGetTypeID() && AXValueGetType(value.as_ptr()) == AX_ERROR }
}

pub fn to_point(value: &Cf) -> Option<CGPoint> {
    let mut out = CGPoint::default();
    unsafe {
        (value.type_id() == AXValueGetTypeID()
            && AXValueGetValue(value.as_ptr(), CG_POINT, (&raw mut out).cast()) != 0).then_some(out)
    }
}

pub fn to_size(value: &Cf) -> Option<CGSize> {
    let mut out = CGSize::default();
    unsafe {
        (value.type_id() == AXValueGetTypeID()
            && AXValueGetValue(value.as_ptr(), CG_SIZE, (&raw mut out).cast()) != 0).then_some(out)
    }
}
