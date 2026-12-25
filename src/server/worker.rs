use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine;

const TOKEN_BYTES: usize = 32;
const EXPIRY: Duration = Duration::from_secs(5);

/// Tracks pending worker IDs created via `POST /worker`. Each ID is single-
/// use and expires after 5 seconds if no WebSocket claims it. Mirrors the
/// Python ``Worker`` + ``recycle`` pair, minus the WebSocket back-reference
/// (the ws layer owns its own connection lifetime, so the registry only
/// needs to know about pending IDs).
pub struct WorkerRegistry {
    inner: Mutex<HashSet<String>>,
}

impl WorkerRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashSet::new()),
        }
    }

    /// The set is only ever inserted into / removed from, so a panic while
    /// holding the lock can't leave it inconsistent: recover from poison.
    fn ids(&self) -> MutexGuard<'_, HashSet<String>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn issue(self: &Arc<Self>) -> String {
        self.issue_with_expiry(EXPIRY)
    }

    fn issue_with_expiry(self: &Arc<Self>, expiry: Duration) -> String {
        let id = generate_id();
        self.ids().insert(id.clone());
        let this = Arc::clone(self);
        let expire_id = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(expiry).await;
            // Best-effort cleanup. If the WS handler already claimed the
            // token, this is a no-op. If it hasn't, the token is now
            // dead and any future ``/connect?id=...`` rejects.
            this.ids().remove(&expire_id);
        });
        id
    }

    /// Claim and remove the token. Returns true if the token was valid and
    /// is now consumed; false if it was missing or already expired.
    pub fn claim(&self, id: &str) -> bool {
        self.ids().remove(id)
    }
}

/// A random URL-safe token: 256 bits from the OS, as text.
pub fn generate_id() -> String {
    let mut buf = [0u8; TOKEN_BYTES];
    // The OS CSPRNG (getrandom(2) / BCryptGenRandom). It only fails if the
    // OS has no entropy source at all, which no supported platform lacks.
    getrandom::fill(&mut buf).expect("OS random number generator unavailable");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{WorkerRegistry, generate_id};

    #[test]
    fn generate_id_produces_unique_url_safe_tokens() {
        let a = generate_id();
        let b = generate_id();
        // 32 random bytes base64url-encoded without padding is always 43 chars.
        assert_eq!(a.len(), 43);
        assert_eq!(b.len(), 43);
        assert_ne!(a, b);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "unexpected character in token: {a}"
        );
    }

    #[tokio::test]
    async fn issue_and_claim_are_single_use_and_independent() {
        let registry = Arc::new(WorkerRegistry::new());
        let first = registry.issue();
        let second = registry.issue();
        assert_ne!(first, second);

        assert!(!registry.claim("unknown-worker-id"));
        assert!(registry.claim(&first));
        // Second claim of the same ID fails without disturbing other issued IDs.
        assert!(!registry.claim(&first));
        assert!(registry.claim(&second));
        assert!(!registry.claim(&second));
    }

    #[tokio::test]
    async fn unclaimed_worker_id_expires_and_claimed_cleanup_is_harmless() {
        let registry = Arc::new(WorkerRegistry::new());
        let claimed = registry.issue_with_expiry(Duration::from_millis(35));
        let expired = registry.issue_with_expiry(Duration::from_millis(35));

        assert!(registry.claim(&claimed));
        assert!(registry.ids().contains(&expired));

        // Wait until the expiry task removes the unclaimed token (bounded so
        // slow CI hosts never flake).
        let deadline = Instant::now() + Duration::from_secs(2);
        while registry.ids().contains(&expired) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !registry.ids().contains(&expired),
            "unclaimed worker id should have expired"
        );
        assert!(!registry.claim(&expired));

        // Issuing a fresh token after earlier expiry tasks have run still works.
        let fresh = registry.issue_with_expiry(Duration::from_secs(5));
        assert!(registry.claim(&fresh));
    }
}
