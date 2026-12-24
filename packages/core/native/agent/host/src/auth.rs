use axum::http::{HeaderMap, header};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

pub const LIFETIME: u64 = 300;
type Signer = Hmac<Sha256>;

pub struct Auth {
    password: [u8; 32],
    signing: Signer,
    codes: Mutex<VecDeque<(Instant, String)>>,
}

impl Auth {
    pub fn new(password: &str) -> Self {
        let mut key = Signer::new_from_slice(password.as_bytes())
            .expect("HMAC supports variable length keys");
        key.update(b"opencode-session-v1");
        Self {
            password: Sha256::digest(password.as_bytes()).into(),
            signing: Signer::new_from_slice(&key.finalize().into_bytes()).expect("SHA256 key"),
            codes: Mutex::new(VecDeque::new()),
        }
    }

    pub fn authorized(&self, headers: &HeaderMap, allow_pair: bool) -> bool {
        let Some((scheme, encoded)) = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.split_once(' '))
        else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("Basic")
            || headers.get_all(header::AUTHORIZATION).iter().count() != 1
        {
            return false;
        }
        let Ok(bytes) = STANDARD.decode(encoded) else {
            return false;
        };
        let Some(pass) = bytes.strip_prefix(b"opencode:") else {
            return false;
        };
        if bool::from(self.password.ct_eq(&Sha256::digest(pass))) {
            return true;
        }
        if !allow_pair {
            return false;
        }
        let Some((stamp, signature)) = std::str::from_utf8(pass)
            .ok()
            .and_then(|token| token.split_once('.'))
        else {
            return false;
        };
        if !stamp.bytes().all(|c| c.is_ascii_digit())
            || stamp
                .parse::<u64>()
                .map_or(true, |expiry| expiry > 9_007_199_254_740_991)
        {
            return false;
        }
        let Ok(tag) = URL_SAFE_NO_PAD.decode(signature) else {
            return false;
        };
        let mut signer = self.signing.clone();
        signer.update(stamp.as_bytes());
        signer.verify_slice(&tag).is_ok()
    }
    pub fn issue(&self, now: Instant) -> Option<String> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).ok()?;
        let code = URL_SAFE_NO_PAD.encode(bytes);
        let mut codes = self.codes.lock().ok()?;
        if codes.len() >= 1000 {
            codes.pop_front();
        }
        codes.push_back((now + Duration::from_secs(LIFETIME), code.clone()));
        Some(code)
    }
    pub fn redeem(&self, code: &str, now: Instant) -> Option<String> {
        let stamp = (SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() + 400 * 86400)
            .to_string();
        let mut codes = self.codes.lock().ok()?;
        let index = codes.iter().position(|(expires, key)| {
            *expires > now && bool::from(key.as_bytes().ct_eq(code.as_bytes()))
        })?;
        codes.remove(index)?;
        let mut signer = self.signing.clone();
        signer.update(stamp.as_bytes());
        Some(format!(
            "{stamp}.{}",
            URL_SAFE_NO_PAD.encode(signer.finalize().into_bytes())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_use_and_exact_expiry() {
        let auth = Auth::new(&URL_SAFE_NO_PAD.encode(getrandom::u64().unwrap().to_ne_bytes()));
        let now = Instant::now();
        let code = auth.issue(now).unwrap();
        assert!(
            auth.redeem(&code, now + Duration::from_secs(LIFETIME))
                .is_none()
        );
        let next = auth.issue(now).unwrap();
        assert!(auth.redeem(&next, now).is_some());
        assert!(auth.redeem(&next, now).is_none());
    }
}
