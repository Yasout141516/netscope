//! Fires a unit message whenever Windows reports an IP interface change.

use std::ffi::c_void;

use tokio::sync::mpsc::{channel, Receiver, Sender};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;

pub struct NetWatcher {
    handle: HANDLE,
    /// Leaked `Box<Sender<()>>`; freed in `Drop` after the callback is cancelled.
    ctx: *mut Sender<()>,
    /// Win32 error from registration; `None` means registered.
    error: Option<u32>,
}

// SAFETY: the handle is an opaque registration token and the context is a
// `Sender`, which is itself Send + Sync; both are only released in `Drop`.
unsafe impl Send for NetWatcher {}
unsafe impl Sync for NetWatcher {}

unsafe extern "system" fn on_change(
    ctx: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` is the boxed Sender passed at registration; it stays alive
    // until Drop has cancelled the registration (which waits for callbacks).
    let tx = unsafe { &*(ctx as *const Sender<()>) };
    // A full channel means a wake-up is already pending: bursts coalesce.
    let _ = tx.try_send(());
}

impl NetWatcher {
    /// Starts watching. If registration fails the receiver never fires, so
    /// callers must check `registration_error()` and fall back to polling.
    pub fn start() -> (NetWatcher, Receiver<()>) {
        let (tx, rx) = channel(1);
        let ctx = Box::into_raw(Box::new(tx));
        let mut handle = HANDLE::default();
        // SAFETY: `ctx` is a valid pointer kept alive until Drop; `handle` is a
        // live out-pointer; the callback matches PIPINTERFACE_CHANGE_CALLBACK.
        let rc = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(on_change),
                Some(ctx as *const c_void),
                0,
                &mut handle,
            )
        };
        let error = (rc.0 != 0).then_some(rc.0);
        if error.is_some() {
            handle = HANDLE::default();
        }
        (NetWatcher { handle, ctx, error }, rx)
    }

    /// `None` when registered; otherwise the Win32 error code.
    pub fn registration_error(&self) -> Option<u32> {
        self.error
    }
}

impl Drop for NetWatcher {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: the handle came from NotifyIpInterfaceChange; cancelling
            // waits for any in-flight callback, so the context is safe to free next.
            unsafe {
                let _ = CancelMibChangeNotify2(self.handle);
            }
        }
        // SAFETY: `ctx` came from Box::into_raw and no callback can run now.
        unsafe { drop(Box::from_raw(self.ctx)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_watcher_is_send_sync() {
        fn assert_ss<T: Send + Sync + 'static>() {}
        assert_ss::<NetWatcher>();
    }
}
