//! Single-shot CEF callbacks and completion tracking for multi-part operations.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cef::rc::Rc;
use cef::{
    CompletionCallback, CookieManager, DeleteCookiesCallback, ImplCompletionCallback,
    ImplDeleteCookiesCallback, ImplSetCookieCallback, SetCookieCallback, WrapCompletionCallback,
    WrapDeleteCookiesCallback, WrapSetCookieCallback, wrap_completion_callback,
    wrap_delete_cookies_callback, wrap_set_cookie_callback,
};

use super::{WireCookie, digest};

pub(crate) fn visit_all<F>(mgr: &CookieManager, include_probe: bool, on_done: F)
where
    F: FnOnce(Result<Vec<WireCookie>, &'static str>) + Send + 'static,
{
    digest::visit_all_filtered(mgr, include_probe, false, move |res| {
        on_done(res.map(|(cookies, _)| cookies));
    });
}

struct CompletionOnce {
    cb: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Drop for CompletionOnce {
    fn drop(&mut self) {
        if let Some(cb) = self.cb.lock().unwrap().take() {
            cb();
        }
    }
}

wrap_completion_callback! {
    struct OnceCompletion {
        inner: Arc<CompletionOnce>,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            if let Some(cb) = self.inner.cb.lock().unwrap().take() {
                cb();
            }
        }
    }
}

pub(crate) fn completion_cb<F: FnOnce() + Send + 'static>(cb: F) -> CompletionCallback {
    OnceCompletion::new(Arc::new(CompletionOnce {
        cb: Mutex::new(Some(Box::new(cb))),
    }))
}

struct SetOnce {
    cb: Mutex<Option<Box<dyn FnOnce(bool) + Send>>>,
}

impl Drop for SetOnce {
    fn drop(&mut self) {
        if let Some(cb) = self.cb.lock().unwrap().take() {
            cb(false);
        }
    }
}

wrap_set_cookie_callback! {
    struct OnceSetCookie {
        inner: Arc<SetOnce>,
    }

    impl SetCookieCallback {
        fn on_complete(&self, success: std::os::raw::c_int) {
            if let Some(cb) = self.inner.cb.lock().unwrap().take() {
                cb(success != 0);
            }
        }
    }
}

pub(crate) fn set_cookie_cb<F: FnOnce(bool) + Send + 'static>(cb: F) -> SetCookieCallback {
    OnceSetCookie::new(Arc::new(SetOnce {
        cb: Mutex::new(Some(Box::new(cb))),
    }))
}

struct DeleteOnce {
    cb: Mutex<Option<Box<dyn FnOnce(i32) + Send>>>,
}

impl Drop for DeleteOnce {
    fn drop(&mut self) {
        if let Some(cb) = self.cb.lock().unwrap().take() {
            cb(-1);
        }
    }
}

wrap_delete_cookies_callback! {
    struct OnceDeleteCookies {
        inner: Arc<DeleteOnce>,
    }

    impl DeleteCookiesCallback {
        fn on_complete(&self, num_deleted: std::os::raw::c_int) {
            if let Some(cb) = self.inner.cb.lock().unwrap().take() {
                cb(num_deleted);
            }
        }
    }
}

pub(super) fn delete_cookies_cb<F: FnOnce(i32) + Send + 'static>(cb: F) -> DeleteCookiesCallback {
    OnceDeleteCookies::new(Arc::new(DeleteOnce {
        cb: Mutex::new(Some(Box::new(cb))),
    }))
}

/// Runs `done` once, when the last of its parts ends, with whether every part succeeded. A part
/// dropped without running counts as failed (`completion_cb`'s drop runs it).
pub(crate) struct Join {
    left: AtomicUsize,
    ok: AtomicBool,
    done: Mutex<Option<Box<dyn FnOnce(bool) + Send>>>,
}

impl Join {
    pub(crate) fn new(parts: usize, done: Box<dyn FnOnce(bool) + Send>) -> Arc<Join> {
        Arc::new(Join { left: AtomicUsize::new(parts), ok: AtomicBool::new(true), done: Mutex::new(Some(done)) })
    }
}

pub(crate) trait JoinPart {
    fn part(&self) -> Box<dyn FnOnce(bool) + Send>;
}

impl JoinPart for Arc<Join> {
    fn part(&self) -> Box<dyn FnOnce(bool) + Send> {
        let join = self.clone();
        Box::new(move |ok| {
            if !ok {
                join.ok.store(false, Ordering::Release);
            }
            if join.left.fetch_sub(1, Ordering::AcqRel) == 1
                && let Some(done) = join.done.lock().unwrap().take()
            {
                done(join.ok.load(Ordering::Acquire));
            }
        })
    }
}
