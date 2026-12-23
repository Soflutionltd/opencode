//! Newline-delimited MCP messages. Keep partial UTF-8 bytes between pipe reads.
#[derive(Default)]
pub struct Frames {
    pending: Vec<u8>,
}

impl Frames {
    /// Deliver complete messages preceding an oversized frame before closing the pipe.
    pub fn push(&mut self, bytes: &[u8], limit: usize) -> (Vec<Vec<u8>>, bool) {
        let mut lines = Vec::new();
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            let complete = part.last() == Some(&b'\n');
            let content = &part[..part.len() - usize::from(complete)];
            if content.len() > limit.saturating_sub(self.pending.len()) {
                self.pending = Vec::new();
                return (lines, true);
            }
            self.pending.extend_from_slice(content);
            if complete {
                lines.push(std::mem::take(&mut self.pending));
            }
        }
        (lines, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_bytes_and_counts_carriage_return() {
        let mut frames = Frames::default();
        for byte in "🎈".as_bytes() {
            assert_eq!(frames.push(&[*byte], 4), (vec![], false));
        }
        assert_eq!(
            frames.push(b"\nok\r\n1234\r\n", 4),
            (vec!["🎈".as_bytes().to_vec(), b"ok\r".to_vec()], true)
        );
    }
    #[test]
    fn enforce_limit_before_newline_and_isolate_connections() {
        let mut first = Frames::default();
        assert_eq!(first.push(b"abc", 3), (vec![], false));
        assert_eq!(Frames::default().push(b"d\n", 3), (vec![vec![b'd']], false));
        assert_eq!(first.push(b"d", 3), (vec![], true));
    }
}
