//! The token a remote server is sent: the account in use when it connected, renewed as needed.
use super::oauth::{self, Challenge, Renewal, Target};
use crate::{Host, Shared, chatgpt::now, connect, unavailable};
use serde_json::Value;
use std::sync::{
    Arc, Mutex, PoisonError, Weak,
    atomic::{AtomicBool, Ordering},
};

/// Short-lived tokens are left alone until this close to their end.
const MARGIN: i64 = 30 * 1000;

pub struct Access {
    host: Weak<Host>,
    target: Arc<Target>,
    /// The account of this connection. It never moves to another one.
    credential: Option<String>,
    /// The token last sent.
    sent: Mutex<Option<String>>,
    /// A renewal that was refused before its time is not tried again until the server objects.
    spent: Mutex<Option<String>>,
    closing: AtomicBool,
}

pub enum Denied {
    /// Only a new sign-in helps.
    Login,
    /// The account is still good, but could not be used now.
    Later(String),
}

fn set(place: &Mutex<Option<String>>, value: Option<String>) {
    *place.lock().unwrap_or_else(PoisonError::into_inner) = value;
}

fn get(place: &Mutex<Option<String>>) -> Option<String> {
    place.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn filled(value: &Value) -> Option<String> {
    let text = value.as_str().filter(|text| !text.is_empty());
    text.map(str::to_owned)
}

fn due(account: &Value) -> bool {
    let end = account["expires"].as_i64().unwrap_or_default();
    end != 0 && end <= now() + MARGIN
}

impl Access {
    pub(super) fn credential(&self) -> Option<&String> {
        self.credential.as_ref()
    }

    /// A project binding selects its own account without switching the user's active one.
    pub async fn new(host: &Weak<Host>, target: Arc<Target>, pinned: Option<&String>) -> Self {
        let credential = match (host.upgrade(), pinned) {
            (Some(owner), Some(key)) => {
                let key = key.clone();
                let integration = target.integration.clone();
                owner
                    .persist(move |db| {
                        let found = db.credential(&key).map_err(|_| unavailable())?;
                        Ok(found
                            .filter(|row| {
                                row.integration == integration && !connect::rejected(&row.value)
                            })
                            .map(|row| row.id))
                    })
                    .await
                    .ok()
                    .flatten()
            }
            (Some(owner), None) => connect::active(&owner, &target.integration).await,
            (None, _) => None,
        };
        Self {
            host: host.clone(),
            target,
            credential,
            sent: Mutex::default(),
            spent: Mutex::default(),
            closing: AtomicBool::new(false),
        }
    }

    /// Closing a session still sends a request. It must not start a renewal nobody would wait for.
    pub fn close(&self) {
        self.closing.store(true, Ordering::Relaxed);
    }

    async fn read(&self) -> Option<Value> {
        let (host, key) = (self.host.upgrade()?, self.credential.clone()?);
        let found = host.persist(move |db| db.credential(&key).map_err(|_| unavailable()));
        found
            .await
            .ok()?
            .filter(|found| found.integration == self.target.integration)
            .map(|found| found.value)
    }

    pub async fn token(&self) -> Option<String> {
        if self.closing.load(Ordering::Relaxed) {
            return get(&self.sent);
        }
        let mut account = self.read().await?;
        let refresh = filled(&account["refresh"]);
        if due(&account)
            && refresh.is_some()
            && refresh != get(&self.spent)
            && account["metadata"]["discovery"].is_object()
        {
            // If this fails, the current token goes out and the server decides.
            match self.renew(due, Challenge::default(), false).await {
                Ok(renewed) => account = renewed,
                Err(Denied::Login) => set(&self.spent, refresh),
                Err(Denied::Later(_)) => {}
            }
        }
        let token = filled(&account["access"]);
        set(&self.sent, token.clone());
        token
    }

    /// After the server refused the last token: gets another one, or says why there is none.
    pub async fn refused(&self, challenge: Challenge) -> Result<(), Denied> {
        if self.closing.load(Ordering::Relaxed) {
            return Err(Denied::Login);
        }
        let last = get(&self.sent);
        // Another connection may have renewed it already.
        let stale = move |account: &Value| filled(&account["access"]) == last;
        let renewed = self.renew(stale, challenge, true).await?;
        filled(&renewed["access"]).map(drop).ok_or(Denied::Login)
    }

    /// Everyone who shares the account waits for one renewal, which runs to its end: the answer to one
    /// that was cut off would be lost.
    async fn renew(
        &self,
        stale: impl Fn(&Value) -> bool + Send + 'static,
        challenge: Challenge,
        sign_out: bool,
    ) -> Result<Value, Denied> {
        let host = self.host.upgrade().ok_or(Denied::Login)?;
        let key = self.credential.clone().ok_or(Denied::Login)?;
        let (owner, target) = (host.clone(), self.target.clone());
        let work = async move { renew(&owner, &target, key, stale, challenge, sign_out).await };
        host.accounts.finish(work).await.map_err(later)?
    }
}

fn later(_: crate::Failure) -> Denied {
    Denied::Later("Storage unavailable".into())
}

async fn renew(
    host: &Shared,
    target: &Target,
    key: String,
    stale: impl Fn(&Value) -> bool,
    challenge: Challenge,
    sign_out: bool,
) -> Result<Value, Denied> {
    let turn = host.accounts.turn(&key);
    let _turn = turn.lock().await;
    let id = key.clone();
    let found = host.persist(move |db| db.credential(&id).map_err(|_| unavailable()));
    let before = found
        .await
        .map_err(later)?
        .filter(|row| row.integration == target.integration)
        .ok_or(Denied::Login)?
        .value;
    if !stale(&before) {
        return Ok(before);
    }
    if filled(&before["refresh"]).is_none() {
        return Err(Denied::Login);
    }
    let after = match oauth::renew(target, &before, &challenge).await {
        Renewal::Renewed(after) => after,
        // Kept without its tokens, so no other account takes over unnoticed.
        Renewal::Refused if sign_out => connect::ended(&before),
        Renewal::Refused | Renewal::Elsewhere => return Err(Denied::Login),
        Renewal::Failed(reason) => {
            return Err(Denied::Later(format!(
                "Could not refresh the OAuth token: {reason}"
            )));
        }
    };
    let id = key.clone();
    let saved = host.persist(move |db| {
        db.renew_credential(&id, &before, &after)
            .map_err(|_| unavailable())
    });
    let value = saved.await.map_err(later)?.ok_or(Denied::Login)?;
    if connect::rejected(&value) {
        host.connected(&target.integration, &key, None);
        return Err(Denied::Login);
    }
    Ok(value)
}
