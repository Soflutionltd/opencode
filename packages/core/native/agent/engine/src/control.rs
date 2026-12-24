//! Run, approval and extension state, independent of the host's async runtime.
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct RunState {
    stopping: bool,
    settled: bool,
    silenced: bool,
    notified: bool,
    interrupted: bool,
}

impl RunState {
    pub fn joinable(&self) -> bool {
        !self.stopping && !self.settled
    }
    pub fn stopping(&self) -> bool {
        self.stopping
    }
    pub fn silenced(&self) -> bool {
        self.silenced
    }
    pub fn silence(&mut self) {
        self.silenced = !self.stopping;
    }
    pub fn interrupt(&mut self) -> bool {
        self.interrupted = true;
        if !self.joinable() {
            return false;
        }
        self.stopping = true;
        true
    }
    pub fn settle(&mut self) {
        self.settled = true;
    }
    pub fn poke(&mut self) {
        self.notified = true;
    }

    // One owner polls the durable inbox. A concurrent interrupt invalidates even
    // a positive poll; a poke after a negative poll must also be observed.
    pub fn begin_check(&mut self) {
        self.notified = false;
        self.interrupted = false;
    }
    pub fn retry(&self, next: bool) -> bool {
        self.interrupted || (!next && self.notified)
    }
}

struct Approval {
    id: String,
    session: String,
    message: Option<String>,
    required: bool,
    claimed: bool,
}

#[derive(Default)]
pub struct ApprovalIndex(Vec<Approval>);

impl ApprovalIndex {
    pub fn insert(
        &mut self,
        id: String,
        session: String,
        message: Option<String>,
        required: bool,
    ) -> bool {
        if self.0.iter().any(|entry| entry.id == id) {
            return false;
        }
        self.0.push(Approval {
            id,
            session,
            message,
            required,
            claimed: false,
        });
        true
    }
    pub fn claim(&mut self, id: &str) -> bool {
        let Some(entry) = self
            .0
            .iter_mut()
            .find(|entry| entry.id == id && !entry.claimed)
        else {
            return false;
        };
        entry.claimed = true;
        true
    }
    pub fn release(&mut self, id: &str) {
        if let Some(entry) = self.0.iter_mut().find(|entry| entry.id == id) {
            entry.claimed = false;
        }
    }
    pub fn remove(&mut self, id: &str) {
        self.0.retain(|entry| entry.id != id);
    }
    // Already claimed requests belong to their reply, even during shutdown.
    pub fn close(&mut self) -> Vec<String> {
        self.0
            .drain(..)
            .filter(|entry| !entry.claimed)
            .map(|entry| entry.id)
            .collect()
    }
    pub fn session(&self, session: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|entry| entry.session == session)
            .map(|entry| entry.id.clone())
            .collect()
    }
    pub fn siblings(&self, session: &str, message: Option<&str>) -> Vec<String> {
        self.0
            .iter()
            .filter(|entry| {
                !entry.claimed && entry.session == session && entry.message.as_deref() == message
            })
            .map(|entry| entry.id.clone())
            .collect()
    }
    pub fn recheck(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|entry| !entry.claimed && !entry.required)
            .map(|entry| entry.id.clone())
            .collect()
    }
}

pub struct PluginPlan {
    pre: Vec<String>,
    post: Vec<String>,
    packages: HashMap<String, String>,
    guarded: HashSet<String>,
    enabled: HashSet<String>,
}

impl PluginPlan {
    pub fn new(pre: Vec<String>, post: Vec<String>, guarded: Vec<String>) -> Self {
        let enabled = pre.iter().chain(&post).cloned().collect();
        Self {
            pre,
            post,
            packages: HashMap::new(),
            guarded: guarded.into_iter().collect(),
            enabled,
        }
    }
    pub fn select(&mut self, target: &str, remove: bool) -> bool {
        let prefix = target.strip_suffix(".*");
        let mut selected = target == "*" || prefix.is_some() || target.starts_with("opencode.");
        for id in self
            .pre
            .iter()
            .chain(&self.post)
            .chain(self.packages.values())
        {
            if target != "*"
                && !prefix.map_or_else(
                    || id == target,
                    |base| {
                        id.strip_prefix(base)
                            .is_some_and(|tail| tail.starts_with('.'))
                    },
                )
            {
                continue;
            }
            selected = true;
            if remove {
                if !self.guarded.contains(id) {
                    self.enabled.remove(id);
                }
            } else {
                self.enabled.insert(id.clone());
            }
        }
        selected
    }
    pub fn replace(&mut self, target: String, id: Option<String>) {
        if let Some(previous) = self.packages.remove(&target) {
            self.enabled.remove(&previous);
        }
        if let Some(id) = id {
            self.enabled.insert(id.clone());
            self.packages.insert(target, id);
        }
    }
    // The host retains the modules in insertion order. Resolve duplicates across
    // all three groups, including collisions between a package and a builtin.
    pub fn order(&self, packages: Vec<String>) -> Vec<u32> {
        let mut seen = HashSet::new();
        self.pre
            .iter()
            .chain(&packages)
            .chain(&self.post)
            .map(|id| {
                if !self.enabled.contains(id) {
                    0
                } else if seen.insert(id) {
                    1
                } else {
                    2
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_wakes_and_interrupts_invalidate_settlement() {
        let mut run = RunState::default();
        assert!(run.joinable());
        assert!(run.interrupt());
        run.settle();
        run.begin_check();
        assert!(!run.interrupt());
        assert!(run.retry(true));
        run.begin_check();
        run.poke();
        assert!(run.retry(false));
        run.begin_check();
        assert!(!run.retry(false));
        assert!(!run.joinable());
        let mut finished = RunState::default();
        finished.settle();
        assert!(!finished.interrupt());
        assert!(!finished.stopping());
    }
    #[test]
    fn approvals_have_one_owner_and_scoped_rejection() {
        let mut approvals = ApprovalIndex::default();
        for (id, session, message, required) in [
            ("a", "s", "m", false),
            ("b", "s", "m", true),
            ("c", "t", "m", false),
            ("d", "s", "n", false),
        ] {
            assert!(approvals.insert(id.into(), session.into(), Some(message.into()), required));
        }
        assert!(!approvals.insert("a".into(), "t".into(), None, false));
        assert!(approvals.claim("a"));
        assert!(!approvals.claim("a"));
        assert_eq!(approvals.siblings("s", Some("m")), ["b"]);
        assert_eq!(approvals.recheck(), ["c", "d"]);
        approvals.release("a");
        assert!(approvals.claim("a"));
        approvals.remove("a");
        assert!(!approvals.claim("a"));
        assert_eq!(approvals.session("s"), ["b", "d"]);
        assert!(approvals.claim("c"));
        assert_eq!(approvals.close(), ["b", "d"]);
        assert!(approvals.close().is_empty());
        assert!(approvals.recheck().is_empty());
    }
    #[test]
    fn extension_order_preserves_guards_and_first_generation() {
        let mut plan = PluginPlan::new(
            vec!["safe".into(), "foo.x".into()],
            vec!["end".into()],
            vec!["safe".into()],
        );
        plan.select("*", true);
        assert!(plan.select("foo.*", false));
        assert!(!plan.select("other", false));
        plan.replace("other".into(), Some("foo.x".into()));
        assert_eq!(plan.order(vec!["foo.x".into()]), [1, 1, 2, 0]);
        plan.replace("other".into(), None);
        assert_eq!(plan.order(vec![]), [1, 0, 0]);
    }
}
