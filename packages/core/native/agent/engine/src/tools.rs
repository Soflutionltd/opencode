//! Model-emitted tool calls. Each local slot corresponds to one host fiber,
//! including last-step refusals. Provider-executed calls never get a local slot.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dispatch {
    Hosted,
    Blocked,
    Execute,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Completion {
    Retry,
    StreamFailure,
    UserStop,
    Resume,
    Interrupt,
    ToolFailure,
    JoinFailure,
    Settle,
}

pub struct Batch {
    last_step: bool,
    terminal: Vec<bool>,
    pub ended: bool,
}

impl Batch {
    pub fn new(last_step: bool) -> Self {
        Self {
            last_step,
            terminal: Vec::new(),
            ended: false,
        }
    }

    pub fn dispatch(&mut self, hosted: bool, terminal: bool) -> Dispatch {
        if hosted {
            return Dispatch::Hosted;
        }
        self.terminal.push(terminal);
        if self.last_step && !terminal {
            Dispatch::Blocked
        } else {
            Dispatch::Execute
        }
    }

    pub fn succeeded(&mut self, slot: usize) -> Result<(), &'static str> {
        self.ended |= *self.terminal.get(slot).ok_or("Unknown tool slot")?;
        Ok(())
    }
}

pub struct Exits {
    pub retry: bool,
    pub stream_failed: bool,
    pub interaction: bool,
    pub user: bool,
    pub closed: bool,
    pub interrupted: bool,
    pub tool_failed: bool,
    pub join_failed: bool,
}

impl Exits {
    /// Resolve after all sibling fibers have settled. A decline beats a location reload.
    pub fn completion(&self) -> Completion {
        if self.retry && !self.interaction && !self.interrupted {
            return Completion::Retry;
        }
        if self.stream_failed {
            return Completion::StreamFailure;
        }
        if self.interaction {
            if self.user {
                return Completion::UserStop;
            }
            if self.closed {
                return Completion::Resume;
            }
            return Completion::Interrupt;
        }
        if self.interrupted && self.tool_failed {
            return Completion::ToolFailure;
        }
        if self.interrupted && self.join_failed {
            return Completion::JoinFailure;
        }
        Completion::Settle
    }
}

/// Byte offsets into the original UTF-8 output. Keep both ends within the
/// existing line and byte budgets, preferring intact lines over partial lines.
pub fn output_bounds(text: &str, max_bytes: usize, max_lines: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let head = bytes.len().min(max_bytes.div_ceil(2));
    let tail = bytes.len().saturating_sub(max_bytes / 2);
    let lines = max_lines.div_ceil(2);
    let start = if lines == 0 || head == 0 {
        0
    } else if let Some((line, _)) = text_bytes_newlines(&bytes[..head]).nth(lines - 1) {
        line + 1
    } else if head == bytes.len() {
        head
    } else if bytes[head] == b'\n' && head + 1 < tail {
        head + 1
    } else {
        let line = bytes[..head]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |index| index + 1);
        if line > head / 2 {
            line
        } else if bytes[head - 1] == b'\r' && bytes[head] == b'\n' {
            head - 1
        } else {
            text.floor_char_boundary(head)
        }
    };
    let lines = max_lines / 2;
    if lines == 0 || tail == bytes.len() {
        return (start, bytes.len());
    }
    let before_final = bytes.len() - usize::from(bytes.last() == Some(&b'\n'));
    let end = if let Some((line, _)) =
        text_bytes_newlines(&bytes[tail.saturating_sub(1)..before_final])
            .rev()
            .nth(lines - 1)
    {
        tail.saturating_sub(1) + line + 1
    } else if tail == 0 || bytes[tail - 1] == b'\n' {
        tail
    } else {
        let line = bytes[tail..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map(|index| index + 1);
        match line {
            Some(offset) if offset * 2 < bytes.len() - tail => tail + offset,
            _ => text.ceil_char_boundary(tail),
        }
    };
    (start, end)
}

fn text_bytes_newlines(bytes: &[u8]) -> impl DoubleEndedIterator<Item = (usize, &u8)> {
    bytes.iter().enumerate().filter(|(_, byte)| **byte == b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_successful_local_terminal_call_can_end_a_step() {
        let mut batch = Batch::new(true);
        assert_eq!(batch.dispatch(true, true), Dispatch::Hosted);
        assert_eq!(batch.dispatch(false, false), Dispatch::Blocked);
        assert_eq!(batch.dispatch(false, true), Dispatch::Execute);
        assert!(!batch.ended);
        batch.succeeded(1).unwrap();
        assert!(batch.ended);
        assert!(batch.succeeded(2).is_err());
    }
    #[test]
    fn decline_beats_reload_and_retry() {
        let mut exits = Exits {
            retry: true,
            stream_failed: false,
            interaction: true,
            user: true,
            closed: true,
            interrupted: true,
            tool_failed: false,
            join_failed: true,
        };
        assert_eq!(exits.completion(), Completion::UserStop);
        exits.user = false;
        assert_eq!(exits.completion(), Completion::Resume);
        exits.interaction = false;
        assert_eq!(exits.completion(), Completion::JoinFailure);
    }
    #[test]
    fn never_split_a_code_point_or_crlf_pair() {
        assert_eq!(output_bounds("a🎈bbbb🎈z", 6, 4), (1, 13));
        assert_eq!(output_bounds("x\r\n12", 4, 2), (1, 3));
        assert_eq!(output_bounds("one\ntwo\nthree\n", 100, 2), (4, 8));
    }
}
