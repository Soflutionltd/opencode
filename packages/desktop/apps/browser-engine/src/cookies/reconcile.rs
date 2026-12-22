//! Reconcile a remote partition with the profile, including the initial sign-in copy.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cef::{CefString, ImplCookieManager, ImplRequestContext, RequestContext};

use super::{
    CookieController, CookieKey, Draining, EngineMsg, InFlightGuard, InitialCopyGuard, LIVE,
    LinkSide, MirrorPartition, Output, ReconcileCtx, SIGNED_OUT, WireCookie, WireSameSite,
    completion_cb, cookie_url, delete_cookies_cb, digest, finish_reconcile, now_unix_secs,
    reconcile_cookie, set_cookie_cb, to_cef_cookie,
};

impl CookieController {
    pub(super) fn reconcile_partition(
        &mut self,
        partition: &str,
        remote_ctx: RequestContext,
        changed: LinkSide,
        notify: Option<(u64, Output)>,
    ) {
        let partition = partition.trim();
        let Some(profile_mgr) = cef::cookie_manager_get_global_manager(None) else {
            self.settle_gate_if_unstarted(partition);
            if let Some((request_id, out_tx)) = notify {
                let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: false });
            }
            return;
        };
        let Some(remote_mgr) = remote_ctx.cookie_manager(None) else {
            self.settle_gate_if_unstarted(partition);
            if let Some((request_id, out_tx)) = notify {
                let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: false });
            }
            return;
        };
        // A new mirror waits until every action of an ended one on this partition is done (`Draining`).
        let drain = self.draining.entry(partition.to_owned()).or_default().clone();
        if !self.mirrors.contains_key(partition) && drain.load(Ordering::Acquire) > 0 {
            if let Some((request_id, out_tx)) = notify {
                let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: true });
            }
            return;
        }
        let is_new = !self.mirrors.contains_key(partition);
        let entry = self
            .mirrors
            .entry(partition.to_owned())
            .or_insert_with(MirrorPartition::new);
        if is_new {
            self.gates.begin_copy(partition, Instant::now());
        }
        if entry
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            *entry.pending_side.lock().unwrap() = Some(changed);
            if let Some((request_id, out_tx)) = notify {
                let _ = out_tx.send(EngineMsg::ProfileActionDone { request_id, ok: true });
            }
            return;
        }
        let in_flight = InFlightGuard::new(entry.in_flight.clone());
        let expected_digests = (notify.is_none() && entry.initial_settled.load(Ordering::Acquire))
            .then(|| *entry.last_settled_digests.lock().unwrap_or_else(|e| e.into_inner()))
            .flatten();
        // Held by this batch until its last callback: an ended mirror's batch keeps the partition draining.
        let ctx = ReconcileCtx {
            profile_mgr,
            remote_mgr,
            base: entry.base.clone(),
            settled_digests: entry.last_settled_digests.clone(),
            cancel: entry.cancel.clone(),
            in_flight,
            initial_guard: (!entry.initial_settled.load(Ordering::Acquire)).then(|| {
                InitialCopyGuard {
                    settled: entry.initial_settled.clone(),
                    pump: self.pump.clone(),
                }
            }),
            batch: Draining::new(drain, self.pump.clone()).start(),
            pump: self.pump.clone(),
            changed,
            notify,
        };
        let Some((expected_profile, expected_remote)) = expected_digests else {
            Self::run_full_reconcile(ctx);
            return;
        };
        let profile_mgr = ctx.profile_mgr.clone();
        digest::visit_digest(&profile_mgr, move |profile_res| {
            if ctx.cancel.load(Ordering::Acquire) != LIVE {
                return;
            }
            let Ok(profile_digest) = profile_res else {
                return;
            };
            if profile_digest != expected_profile {
                *ctx.settled_digests.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Self::run_full_reconcile(ctx);
                return;
            }
            let remote_mgr = ctx.remote_mgr.clone();
            digest::visit_digest(&remote_mgr, move |remote_res| {
                if ctx.cancel.load(Ordering::Acquire) != LIVE {
                    return;
                }
                let Ok(remote_digest) = remote_res else {
                    return;
                };
                if remote_digest != expected_remote {
                    *ctx.settled_digests.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    Self::run_full_reconcile(ctx);
                }
            });
        });
    }

    fn run_full_reconcile(ctx: ReconcileCtx) {
        let ReconcileCtx {
            profile_mgr,
            remote_mgr,
            base: base_arc,
            settled_digests,
            cancel,
            initial_guard,
            in_flight,
            batch,
            pump,
            changed,
            notify,
        } = ctx;
        let profile_mgr_w = profile_mgr.clone();
        let remote_mgr_r = remote_mgr.clone();
        let remote_mgr_w = remote_mgr;

        digest::visit_all_filtered(&profile_mgr, false, true, move |profile_res| {
            if cancel.load(Ordering::Acquire) != LIVE {
                return finish_reconcile(in_flight, initial_guard, batch, notify, true);
            }
            let Ok((profile_list, profile_digest)) = profile_res else {
                return finish_reconcile(in_flight, initial_guard, batch, notify, false);
            };
            digest::visit_all_filtered(&remote_mgr_r, false, true, move |remote_res| {
                if cancel.load(Ordering::Acquire) != LIVE {
                    return finish_reconcile(in_flight, initial_guard, batch, notify, true);
                }
                let Ok((remote_list, remote_digest)) = remote_res else {
                    return finish_reconcile(in_flight, initial_guard, batch, notify, false);
                };
                let mut profile_map = HashMap::with_capacity(profile_list.len());
                for c in profile_list {
                    profile_map.insert(CookieKey::from_cookie(&c), c);
                }
                let mut remote_map = HashMap::with_capacity(remote_list.len());
                for c in remote_list {
                    remote_map.insert(CookieKey::from_cookie(&c), c);
                }
                let mut base = base_arc.lock().unwrap();
                let mut ops: Vec<(LinkSide, CookieKey, Option<WireCookie>, bool)> = Vec::new();
                {
                    let mut apply = |key: &CookieKey,
                                     profile: Option<&WireCookie>,
                                     remote: Option<&WireCookie>| {
                        let step = reconcile_cookie(base.get(key), profile, remote, changed);
                        if let Some(b) = step.base {
                            if base.get(key) != Some(&b) {
                                base.insert(key.clone(), b);
                            }
                        } else {
                            base.remove(key);
                        }
                        if let Some((to, val)) = step.write {
                            let target_secure = match to {
                                LinkSide::Profile => profile,
                                LinkSide::Other => remote,
                            }
                            .is_some_and(|c| c.secure);
                            ops.push((to, key.clone(), val, target_secure));
                        }
                    };
                    for (key, profile) in &profile_map {
                        apply(key, Some(profile), remote_map.get(key));
                    }
                    for (key, remote) in &remote_map {
                        if !profile_map.contains_key(key) {
                            apply(key, None, Some(remote));
                        }
                    }
                }
                base.retain(|key, _| profile_map.contains_key(key) || remote_map.contains_key(key));
                drop(base);

                if ops.is_empty() {
                    if cancel.load(Ordering::Acquire) == LIVE {
                        *settled_digests.lock().unwrap_or_else(|e| e.into_inner()) = Some((profile_digest, remote_digest));
                    }
                    return finish_reconcile(in_flight, initial_guard, batch, notify, true);
                }

                *settled_digests.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let batch = Arc::new(batch);
                let initial_guard = initial_guard.map(Arc::new);
                let in_flight = Arc::new(in_flight);
                let now = now_unix_secs();
                let rem = Arc::new(AtomicUsize::new(ops.len()));
                // What this batch wrote into the profile, removed again if the person signs out
                // everywhere while it is in flight.
                let profile_writes: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
                let notify_arc = Arc::new(Mutex::new(notify));
                for (to, key, maybe_cookie, target_secure) in ops {
                    let target = match to {
                        LinkSide::Profile => &profile_mgr_w,
                        LinkSide::Other => &remote_mgr_w,
                    };
                    let rem_c = rem.clone();
                    let in_flight_c = in_flight.clone();
                    let notify_c = notify_arc.clone();
                    let pump_c = pump.clone();
                    let p_flush = profile_mgr_w.clone();
                    let r_flush = remote_mgr_w.clone();
                    let cancel_c = cancel.clone();
                    let written_c = profile_writes.clone();
                    let batch_c = batch.clone();
                    let initial_c = initial_guard.clone();
                    let finish_one = move || {
                        if rem_c.fetch_sub(1, Ordering::AcqRel) == 1 {
                            // Every write of this batch has landed: one that raced the end of the
                            // mirror is undone now, after it, never before.
                            let ended = cancel_c.load(Ordering::Acquire);
                            if ended != LIVE {
                                let _ = r_flush.delete_cookies(None, None, None);
                            }
                            if ended == SIGNED_OUT {
                                for (url, name) in written_c.lock().unwrap().drain(..) {
                                    let url_cef = CefString::from(url.as_str());
                                    let name_cef = CefString::from(name.as_str());
                                    let _ = p_flush.delete_cookies(Some(&url_cef), Some(&name_cef), None);
                                }
                            }
                            let _ = p_flush.flush_store(None);
                            // The partition stops draining only once this last flush (after any wipe
                            // above, which the cookie store runs first) is done.
                            let batch_done = batch_c.clone();
                            let initial_done = initial_c.clone();
                            let in_flight_done = in_flight_c.clone();
                            let mut cb = completion_cb(move || {
                                drop(batch_done);
                                drop(initial_done);
                                in_flight_done.release();
                                let _ = pump_c.send(crate::Event::Pump(0));
                                if let Some((request_id, out_tx)) = notify_c.lock().unwrap().take()
                                {
                                    let _ = out_tx.send(EngineMsg::ProfileActionDone {
                                        request_id,
                                        ok: true,
                                    });
                                }
                            });
                            let _ = r_flush.flush_store(Some(&mut cb));
                        }
                    };

                    if cancel.load(Ordering::Acquire) != LIVE {
                        finish_one();
                        continue;
                    }
                    if let Some(cookie) = maybe_cookie {
                        if let Some((url, cef_cookie)) = to_cef_cookie(&cookie, now) {
                            if matches!(to, LinkSide::Profile) {
                                profile_writes.lock().unwrap().push((url.clone(), cookie.name.clone()));
                            }
                            let mut cb = set_cookie_cb(move |_| finish_one());
                            let url_cef = CefString::from(url.as_str());
                            let _ = target.set_cookie(Some(&url_cef), Some(&cef_cookie), Some(&mut cb));
                        } else {
                            finish_one();
                        }
                    } else {
                        let dummy = WireCookie {
                            host: key.host.clone(),
                            name: key.name.clone(),
                            value: String::new(),
                            path: key.path.clone(),
                            secure: target_secure,
                            http_only: false,
                            expires: None,
                            same_site: WireSameSite::Unspecified,
                        };
                        let url_del = cookie_url(&dummy);
                        let mut cb = delete_cookies_cb(move |_| finish_one());
                        let url_cef = CefString::from(url_del.as_str());
                        let name_cef = CefString::from(key.name.as_str());
                        let _ = target.delete_cookies(Some(&url_cef), Some(&name_cef), Some(&mut cb));
                    }
                }
            });
        });
    }
}
