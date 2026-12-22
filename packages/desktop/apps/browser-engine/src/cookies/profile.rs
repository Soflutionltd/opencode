//! Profile cookie operations, persistence probing and sign-out.

use std::sync::atomic::Ordering;

use cef::{CefString, CookieManager, ImplCookieManager, ImplRequestContext};

use super::{
    ContextPool, CookieController, Draining, EngineMsg, Join, JoinPart, Output, PROBE_COOKIE_HOST,
    PROBE_COOKIE_NAME, SIGNED_OUT, WireCookie, WireSameSite, completion_cb, delete_cookies_cb,
    now_unix_secs, set_cookie_cb, to_cef_cookie, visit_all,
};

impl CookieController {
    fn resolve_manager(contexts: &ContextPool, partition: Option<&str>) -> Option<CookieManager> {
        match partition {
            None => cef::cookie_manager_get_global_manager(None),
            Some(p) => contexts.remote_context(p).and_then(|ctx| ctx.cookie_manager(None)),
        }
    }

    pub fn list(
        &self,
        contexts: &ContextPool,
        partition: Option<&str>,
        request_id: u64,
        out_tx: Output,
    ) {
        let Some(mgr) = Self::resolve_manager(contexts, partition) else {
            let _ = out_tx.send(EngineMsg::ProfileCookies {
                request_id,
                cookies: Vec::new(),
                error: Some("cookie_manager_unavailable".to_owned()),
            });
            return;
        };
        visit_all(&mgr, false, move |res| {
            let msg = match res {
                Ok(cookies) => EngineMsg::ProfileCookies {
                    request_id,
                    cookies,
                    error: None,
                },
                Err(err) => EngineMsg::ProfileCookies {
                    request_id,
                    cookies: Vec::new(),
                    error: Some(err.to_owned()),
                },
            };
            let _ = out_tx.send(msg);
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_batch(
        &self,
        contexts: &ContextPool,
        partition: Option<&str>,
        cookies: Vec<WireCookie>,
        only_if_empty: bool,
        preserve_existing: bool,
        request_id: u64,
        out_tx: Output,
    ) {
        let mgr = Self::resolve_manager(contexts, partition);
        let mark_mirror = partition.is_none() && self.share_sign_ins;
        crate::cookie_batch::set_batch(
            mgr,
            cookies,
            only_if_empty,
            preserve_existing,
            request_id,
            mark_mirror,
            self.dirty_all_profile.clone(),
            self.pump.clone(),
            out_tx,
        );
    }

    pub fn delete_one(
        &self,
        contexts: &ContextPool,
        partition: Option<&str>,
        url: &str,
        name: &str,
        request_id: u64,
        out_tx: Output,
    ) {
        let lower = url.trim().to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: false });
            return;
        }
        let Some(mgr) = Self::resolve_manager(contexts, partition) else {
            let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: false });
            return;
        };
        let mark_mirror = partition.is_none() && self.share_sign_ins;
        let dirty_flag = self.dirty_all_profile.clone();
        let pump = self.pump.clone();
        let mgr_done = mgr.clone();
        let mut del_cb = delete_cookies_cb(move |deleted| {
            let ok = deleted >= 0;
            let mut flush = completion_cb(move || {
                if mark_mirror {
                    dirty_flag.store(true, Ordering::Release);
                    let _ = pump.send(crate::Event::Pump(0));
                }
                let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok });
            });
            let _ = mgr_done.flush_store(Some(&mut flush));
        });
        let url_cef = CefString::from(url);
        let name_cef = CefString::from(name);
        let _ = mgr.delete_cookies(Some(&url_cef), Some(&name_cef), Some(&mut del_cb));
    }

    /// Writes the short-lived persistence probe cookie (`cookie-check.opencode.invalid`) and
    /// flushes the default cookie store so the host can inspect disk persistence (`probe.ts`).
    pub fn probe_persistence(&self, cache_dir: &str, request_id: u64, out_tx: Output) {
        let Some(mgr) = cef::cookie_manager_get_global_manager(None) else {
            let _ = out_tx.send(EngineMsg::ProfileProbeReady {
                request_id,
                written: false,
                cache_dir: cache_dir.to_owned(),
            });
            return;
        };
        let probe = WireCookie {
            host: PROBE_COOKIE_HOST.to_owned(),
            name: PROBE_COOKIE_NAME.to_owned(),
            value: "1".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: false,
            expires: Some(now_unix_secs() + 600.0),
            same_site: WireSameSite::Lax,
        };
        let Some((url, cef_cookie)) = to_cef_cookie(&probe, now_unix_secs()) else {
            let _ = out_tx.send(EngineMsg::ProfileProbeReady {
                request_id,
                written: false,
                cache_dir: cache_dir.to_owned(),
            });
            return;
        };
        let cache = cache_dir.to_owned();
        let mgr_done = mgr.clone();
        let mut cb = set_cookie_cb(move |ok| {
            if !ok {
                let _ = out_tx.send(EngineMsg::ProfileProbeReady {
                    request_id,
                    written: false,
                    cache_dir: cache,
                });
                return;
            }
            let mut flush = completion_cb(move || {
                let _ = out_tx.send(EngineMsg::ProfileProbeReady {
                    request_id,
                    written: true,
                    cache_dir: cache,
                });
            });
            let _ = mgr_done.flush_store(Some(&mut flush));
        });
        let url_cef = CefString::from(url.as_str());
        let _ = mgr.set_cookie(Some(&url_cef), Some(&cef_cookie), Some(&mut cb));
    }

    /// "Sign out everywhere": deletes all cookies, HTTP auth credentials, and cert exceptions on
    /// both the default profile and every active remote server partition (`profile/index.ts:509-524`).
    /// Note: open tabs also receive CDP `Storage.clearDataForOrigin` + `Network.clearBrowserCache`
    /// from `EngineManager` right beside this call.
    pub fn clear_all(&mut self, contexts: &ContextPool, done: Box<dyn FnOnce(bool) + Send>) {
        // End every mirror so a reconcile in flight writes nothing more and removes what it raced in;
        // the next reconcile starts a fresh one.
        for entry in self.mirrors.values() {
            entry.cancel.store(SIGNED_OUT, Ordering::Release);
            *entry.last_settled_digests.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.mirrors.clear();
        let released = self.gates.settle_all();
        if !released.is_empty() {
            self.released_loads.extend(released);
            let _ = self.pump.send(crate::Event::Pump(0));
        }
        let remotes = contexts.remote_partitions();
        let global = cef::request_context_get_global_context();
        let Some(mgr) = cef::cookie_manager_get_global_manager(None) else {
            return done(false);
        };
        let op_guard = self.track_op();
        let done = Box::new(move |ok| {
            drop(op_guard);
            done(ok);
        });
        // `done` once every partition's sign-ins and cookies are gone and flushed: each remote's
        // HTTP sign-ins and cookies, the shared profile's HTTP sign-ins and cookies.
        let join = Join::new(2 * remotes.len() + 2, done);
        for (partition, ctx) in remotes {
            let auth = join.part();
            let mut auth_cb = completion_cb(move || auth(true));
            ctx.clear_http_auth_credentials(Some(&mut auth_cb));
            let part = join.part();
            let Some(mgr) = ctx.cookie_manager(None) else {
                part(false);
                continue;
            };
            // No new mirror starts on this partition until the wipe and its flush are done.
            let guard = Draining::new(self.draining.entry(partition.clone()).or_default().clone(), self.pump.clone()).start();
            let mgr_f = mgr.clone();
            let mut del_cb = delete_cookies_cb(move |deleted| {
                let mut flushed = completion_cb(move || {
                    drop(guard);
                    part(deleted >= 0);
                });
                let _ = mgr_f.flush_store(Some(&mut flushed));
            });
            let _ = mgr.delete_cookies(None, None, Some(&mut del_cb));
        }
        let auth = join.part();
        match global {
            Some(global_ctx) => {
                let mut auth_cb = completion_cb(move || auth(true));
                global_ctx.clear_http_auth_credentials(Some(&mut auth_cb));
            }
            None => auth(false),
        }
        let part = join.part();
        let mgr_done = mgr.clone();
        let mut del_cb = delete_cookies_cb(move |deleted| {
            let mut flush = completion_cb(move || part(deleted >= 0));
            let _ = mgr_done.flush_store(Some(&mut flush));
        });
        let _ = mgr.delete_cookies(None, None, Some(&mut del_cb));
    }
}
