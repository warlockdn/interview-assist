use std::{cell::Cell, rc::Rc, time::Instant};

use uuid::Uuid;

use crate::{agent::Failure, markdown::MarkdownDoc};

pub struct Session {
    pub id: Uuid,
    pub turns: Vec<Turn>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            turns: Vec::new(),
        }
    }

    pub fn active(&self) -> bool {
        self.turns
            .last()
            .is_some_and(|turn| turn.state == State::Pending)
    }

    pub fn active_turn(&mut self, id: Uuid) -> Option<&mut Turn> {
        self.turns
            .last_mut()
            .filter(|turn| turn.id == id && turn.state == State::Pending)
    }

    pub fn history(&self, recent: Option<usize>) -> Vec<(String, String)> {
        let complete = self
            .turns
            .iter()
            .filter(|turn| turn.state == State::Complete);
        let skip = recent.map_or(0, |limit| complete.clone().count().saturating_sub(limit));
        complete
            .skip(skip)
            .map(|turn| (turn.question.clone(), turn.answer.clone()))
            .collect()
    }
}

pub struct Turn {
    pub id: Uuid,
    pub question: String,
    pub answer: String,
    pub markdown: MarkdownDoc,
    pub destination: String,
    pub state: State,
    pub history_len: usize,
    pub started: Instant,
    pub first_text: Option<Instant>,
    pub measured: Rc<Cell<bool>>,
}

impl Turn {
    pub fn new(
        question: String,
        destination: String,
        history_len: usize,
        started: Instant,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            question,
            answer: String::new(),
            markdown: MarkdownDoc::new(),
            destination,
            state: State::Pending,
            history_len,
            started,
            first_text: None,
            measured: Rc::new(Cell::new(false)),
        }
    }

    pub fn append(&mut self, fragment: &str, received: Instant) {
        if self.first_text.is_none() && !fragment.trim().is_empty() {
            self.first_text = Some(received);
        }
        self.answer.push_str(fragment);
        self.markdown.sync_streaming(&self.answer);
    }

    pub fn finish(&mut self, state: State) {
        self.state = state;
        self.markdown.finish(&self.answer);
    }

    pub fn shorter_history_limit(&self) -> Option<usize> {
        (self.history_len > 0).then_some((self.history_len / 2).min(3))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Complete,
    Incomplete(Incomplete),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Incomplete {
    Stopped,
    Agent(Failure),
    Keychain(&'static str),
    ConnectionEnded,
}

impl Incomplete {
    pub fn message(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped locally. The remote operation may still finish.",
            Self::Agent(failure) => failure.message(),
            Self::Keychain(message) => message,
            Self::ConnectionEnded => {
                "The connection ended before completion. Check the service and retry."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_uses_only_complete_turns_in_order_and_reduces_only_on_request() {
        let mut session = Session::new();
        for (question, answer, state) in [
            ("one", "first", State::Complete),
            ("two", "partial", State::Incomplete(Incomplete::Stopped)),
            ("three", "third", State::Complete),
            ("four", "unfinished", State::Pending),
        ] {
            let mut turn = Turn::new(question.into(), "service".into(), 0, Instant::now());
            turn.answer = answer.into();
            turn.state = state;
            session.turns.push(turn);
        }
        assert_eq!(
            session.history(None),
            [
                ("one".into(), "first".into()),
                ("three".into(), "third".into())
            ]
        );
        assert_eq!(session.history(Some(1)), [("three".into(), "third".into())]);
        assert!(session.history(Some(0)).is_empty());
    }

    #[test]
    fn rejects_events_after_stop_completion_or_session_reset() {
        let mut session = Session::new();
        let turn = Turn::new("one".into(), "service".into(), 0, Instant::now());
        let id = turn.id;
        session.turns.push(turn);
        session.active_turn(id).unwrap().state = State::Incomplete(Incomplete::Stopped);
        assert!(session.active_turn(id).is_none());
        let mut fresh = Session::new();
        fresh.turns.push(Turn::new(
            "new question".into(),
            "service".into(),
            0,
            Instant::now(),
        ));
        assert_ne!(session.id, fresh.id);
        assert!(fresh.active_turn(id).is_none());
        let active_id = fresh.turns[0].id;
        fresh.active_turn(active_id).unwrap().state = State::Complete;
        assert!(fresh.active_turn(active_id).is_none());
    }
}
