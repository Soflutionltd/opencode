//! Account affinity uses opaque indexes. Login folders and credentials stay in the host.
pub struct Accounts {
    count: u32,
    start: u32,
    tried: u32,
}

impl Accounts {
    pub fn new(count: u32, preferred: Option<u32>) -> Self {
        Self {
            count,
            start: preferred.filter(|index| *index < count).unwrap_or_default(),
            tried: 0,
        }
    }

    pub fn current(&self) -> u32 {
        self.start
    }

    pub fn advance(&mut self, limited: bool, visible: bool) -> Option<u32> {
        if visible || !limited || self.tried + 1 >= self.count {
            return None;
        }
        self.tried += 1;
        self.start = (self.start + 1) % self.count;
        Some(self.start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn affinity_wraps_only_once_before_visible_output() {
        let mut cycle = Accounts::new(3, Some(2));
        assert_eq!(cycle.current(), 2);
        assert_eq!(cycle.advance(true, false), Some(0));
        assert_eq!(cycle.advance(true, false), Some(1));
        assert_eq!(cycle.advance(true, false), None);
        assert_eq!(Accounts::new(1, None).advance(true, false), None);
        assert_eq!(Accounts::new(2, Some(9)).current(), 0);
        assert_eq!(Accounts::new(2, None).advance(true, true), None);
        assert_eq!(Accounts::new(2, None).advance(false, false), None);
    }
}
