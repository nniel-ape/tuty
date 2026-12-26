//! Bridge AppKit's system quit request into the same flow as Command-Q.
//! GPUI 0.3 only reports applicationWillTerminate, after cancellation is impossible.
use anyhow::{Context, Result, ensure};
use objc2::{
    MainThreadMarker, ffi,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
use objc2_foundation::NSAppleEventManager;
use std::cell::{Cell, OnceCell};
use tokio::sync::mpsc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    AwaitingReply,
    Finished,
}

thread_local! {
    static REQUEST: OnceCell<mpsc::Sender<()>> = const { OnceCell::new() };
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Running) };
}

/// Menu actions have no repeat flag. Ask AppKit only for real key-down events.
pub(crate) fn repeated_key() -> bool {
    MainThreadMarker::new()
        .and_then(|main| NSApplication::sharedApplication(main).currentEvent())
        .is_some_and(|event| {
            event.r#type() == objc2_app_kit::NSEventType::KeyDown && event.isARepeat()
        })
}

/// Install before GPUI sets its delegate, so AppKit sees the optional method.
/// Never replace an existing implementation on a future platform version.
pub fn install() -> Result<mpsc::Receiver<()>> {
    let class = AnyClass::get(c"GPUIApplicationDelegate").context("Missing GPUI app delegate")?;
    let selector = sel!(applicationShouldTerminate:);
    ensure!(
        class.instance_method(selector).is_none(),
        "GPUI already handles app termination"
    );
    type ShouldTerminate = extern "C-unwind" fn(*mut AnyObject, Sel, *mut NSApplication) -> Reply;
    // SAFETY: GPUI registers this class at load time. AppKit calls this
    // selector on the main thread with self, _cmd and its NSApplication.
    // The delegate protocol returns NSUInteger (Q on 64-bit macOS). Erasing
    // the function pointer to Imp leaves its C calling convention intact.
    let added = unsafe {
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            std::mem::transmute::<ShouldTerminate, Imp>(should_terminate),
            c"Q@:@".as_ptr(),
        )
    };
    ensure!(
        added.as_bool(),
        "Could not register the system quit handler"
    );
    let (sender, receiver) = mpsc::channel(1);
    REQUEST
        .with(|slot| slot.set(sender))
        .ok()
        .context("Already registered")?;
    Ok(receiver)
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut NSApplication) -> Reply {
    if PHASE.get() == Phase::Finished {
        return Reply::TerminateNow;
    }
    // Never re-enter GPUI during an AppKit callback.
    if PHASE.get() == Phase::AwaitingReply {
        return Reply::TerminateLater;
    }
    let queued = REQUEST.with(|slot| slot.get().is_some_and(|tx| tx.try_send(()).is_ok()));
    // A system Apple event can wait for an explicit reply. GPUI's direct
    // terminate: runs on the main dispatch queue. Entering AppKit's modal
    // wait there would block that same queue from servicing Quit. Let the
    // queued action finish and reissue termination after draining instead.
    if queued
        && NSAppleEventManager::sharedAppleEventManager()
            .currentAppleEvent()
            .is_some()
    {
        PHASE.set(Phase::AwaitingReply);
        Reply::TerminateLater
    } else {
        Reply::TerminateCancel
    }
}

fn reply(allow: bool) -> bool {
    let next = if allow {
        Phase::Finished
    } else {
        Phase::Running
    };
    if PHASE.replace(next) != Phase::AwaitingReply {
        return false;
    }
    let main = MainThreadMarker::new().expect("GPUI foreground tasks run on the main thread");
    NSApplication::sharedApplication(main).replyToApplicationShouldTerminate(allow);
    true
}

pub fn cancel() {
    if PHASE.get() == Phase::AwaitingReply {
        reply(false);
    }
}

/// Called from a foreground task with no borrow of GPUI's App. Replying yes
/// can synchronously re-enter the platform's will-terminate notification.
pub fn finish() -> bool {
    reply(true)
}
