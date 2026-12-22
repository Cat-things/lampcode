//! Steering: a message the user sends while the agent works, delivered at the next tool boundary.

use std::sync::Mutex;

/// One turn's inbox. It closes when the turn ends, so a message can't get lost in between: the
/// sender is told and keeps it.
#[derive(Default)]
pub struct Steering(Mutex<Inbox>);

#[derive(Default)]
struct Inbox {
    closed: bool,
    messages: Vec<String>,
}

impl Steering {
    /// False when the turn is over and the message was not taken.
    pub fn push(&self, text: String) -> bool {
        let mut b = self.0.lock().unwrap();
        if !b.closed {
            b.messages.push(text);
        }
        !b.closed
    }
    /// What arrived since the last call.
    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap().messages)
    }
    /// End of the turn: closes the inbox when it is empty, otherwise hands over what is in it
    /// and stays open.
    pub(crate) fn take_or_close(&self) -> Vec<String> {
        let mut b = self.0.lock().unwrap();
        b.closed = b.messages.is_empty();
        std::mem::take(&mut b.messages)
    }
    /// Close whatever is left, for a turn that stopped early.
    pub fn close(&self) -> Vec<String> {
        let mut b = self.0.lock().unwrap();
        b.closed = true;
        std::mem::take(&mut b.messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_accepted_after_the_turn_closed() {
        let s = Steering::default();
        assert!(s.push("a".into()));
        assert_eq!(s.take_or_close(), ["a"], "a late message keeps the turn going");
        assert!(s.push("b".into()));
        assert_eq!(s.take(), ["b"]);
        assert!(s.take_or_close().is_empty());
        assert!(!s.push("c".into()));
        assert!(s.close().is_empty());
    }
}
