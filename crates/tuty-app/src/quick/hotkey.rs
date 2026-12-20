//! The global shortcut uses the macOS hot-key registry, without an event tap.
use super::Shortcut;
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::{NonNull, null_mut},
};
use tokio::sync::mpsc;

type EventRef = *mut c_void;
const NOT_HANDLED: i32 = -9874;
const EXCLUSIVE: u32 = 1;

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

const QUICK_ID: HotKeyId = HotKeyId {
    signature: u32::from_be_bytes(*b"Tuty"),
    id: 1,
};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventRef;
    fn InstallEventHandler(
        target: EventRef,
        callback: extern "C" fn(EventRef, EventRef, EventRef) -> i32,
        count: u32,
        types: *const EventType,
        data: EventRef,
        handler: *mut EventRef,
    ) -> i32;
    fn RemoveEventHandler(handler: EventRef) -> i32;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        size: u32,
        actual_size: *mut u32,
        data: EventRef,
    ) -> i32;
    fn RegisterEventHotKey(
        key: u32,
        modifiers: u32,
        id: HotKeyId,
        target: EventRef,
        options: u32,
        hotkey: *mut EventRef,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: EventRef) -> i32;
}

thread_local! {
    static TOGGLE: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

extern "C" fn pressed(_: EventRef, event: EventRef, _: EventRef) -> i32 {
    let mut hotkey = HotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: Carbon supplied a live event and we provide a writable HotKeyId of the exact size.
    let status = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            null_mut(),
            size_of::<HotKeyId>() as u32,
            null_mut(),
            std::ptr::from_mut(&mut hotkey).cast(),
        )
    };
    if status != 0 || hotkey != QUICK_ID {
        return NOT_HANDLED;
    }
    TOGGLE.with(|slot| {
        if let Some(tx) = slot.borrow().as_ref() {
            let _ = tx.try_send(());
        }
    });
    0
}

pub(super) struct Hotkey {
    handler: NonNull<c_void>,
    binding: Option<NonNull<c_void>>,
}

impl Hotkey {
    pub fn new(sender: mpsc::Sender<()>) -> Result<Self, String> {
        let mut handler = null_mut();
        let event = EventType {
            class: u32::from_be_bytes(*b"keyb"),
            kind: 5,
        };
        // SAFETY: installation runs on the main thread. Carbon copies the event spec and
        // uses the static callback until the handler is removed. No user-data pointer is passed.
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                pressed,
                1,
                &event,
                null_mut(),
                &mut handler,
            )
        };
        let handler = NonNull::new(handler)
            .filter(|_| status == 0)
            .ok_or_else(|| format!("Global shortcut handler could not start ({status})."))?;
        TOGGLE.with(|slot| *slot.borrow_mut() = Some(sender));
        Ok(Self {
            handler,
            binding: None,
        })
    }

    pub fn bind(&mut self, shortcut: Shortcut) -> Option<String> {
        if let Some(binding) = self.binding.take() {
            // SAFETY: this is the live registration owned by this object.
            unsafe { UnregisterEventHotKey(binding.as_ptr()) };
        }
        let key = match shortcut {
            Shortcut::ControlOptionSpace => 0x31,
            Shortcut::ControlOptionGrave => 0x32,
            Shortcut::Disabled => return None,
        };
        let mut registration = null_mut();
        // SAFETY: the handler and the application event target are live, and the out pointer
        // points to a stack slot valid for the duration of this synchronous call.
        let status = unsafe {
            RegisterEventHotKey(
                key,
                (1 << 11) | (1 << 12),
                QUICK_ID,
                GetApplicationEventTarget(),
                EXCLUSIVE,
                &mut registration,
            )
        };
        self.binding = NonNull::new(registration).filter(|_| status == 0);
        self.binding
            .is_none()
            .then(|| format!("The global shortcut could not be registered ({status})."))
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        self.bind(Shortcut::Disabled);
        // SAFETY: this object owns the registration and drops it on the application thread.
        unsafe { RemoveEventHandler(self.handler.as_ptr()) };
        TOGGLE.with(|slot| slot.borrow_mut().take());
    }
}
