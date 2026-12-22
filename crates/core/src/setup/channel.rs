//! Only the channel behind the selected button can be confirmed. The query
//! and the resolved ID stay here, never in a submit request from the player.

use std::sync::Arc;

use super::{Candidate, Channel, Effect, Page, Role, Setup, View, short, text, words};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Matches {
    query: String,
    number: usize,
    channels: Vec<Candidate>,
    more: bool,
}

impl Setup<'_> {
    pub(super) fn find(&mut self, query: String, number: usize) -> Page {
        if !self.working() {
            self.operation = None;
        }
        let Some(browser) = self.relay.browser() else {
            return Page::Problem(text::stopped().message);
        };
        let youtube = browser.youtube.clone();
        self.lookup.spawn(async move {
            match youtube.candidates(&query, number).await {
                Ok((mut channels, false)) if number == 0 && channels.len() == 1 => {
                    Page::Choose(channels.remove(0), None)
                }
                Ok((channels, more)) => Page::Matches(Arc::new(Matches {
                    query,
                    number,
                    channels,
                    more,
                })),
                Err(failure) => Page::Problem(short(&failure.message)),
            }
        });
        Page::Finding
    }
}

impl View {
    pub(super) fn selection(&mut self, page: &Page, saved: &[Channel], busy: bool) -> Page {
        self.title = words::ADD;
        let added = |candidate: &Candidate| saved.iter().any(|c| c.id == candidate.channel.id);
        let identity = |candidate: &Candidate| {
            if candidate.handle.is_empty() {
                candidate.channel.id.clone()
            } else {
                short(&candidate.handle)
            }
        };
        match page {
            Page::Finding => self.instructions = words::FINDING.into(),
            Page::Problem(message) => self.instructions.clone_from(message),
            Page::Matches(found) => {
                self.instructions = if found.channels.is_empty() {
                    words::NO_MATCH.into()
                } else {
                    words::matches(&short(&found.query))
                };
                for candidate in &found.channels {
                    let note = words::identity(&identity(candidate), added(candidate));
                    self.action(
                        short(&candidate.channel.title),
                        Effect::Show(Page::Choose(candidate.clone(), Some(found.clone()))),
                        None,
                        Some(note),
                        None,
                    );
                }
                if found.number > 0 {
                    self.button(
                        words::PREVIOUS,
                        Role::Previous,
                        Effect::Find(found.query.clone(), found.number - 1),
                    );
                }
                if found.more {
                    self.button(
                        words::NEXT,
                        Role::Next,
                        Effect::Find(found.query.clone(), found.number + 1),
                    );
                }
            }
            Page::Choose(candidate, previous) => {
                self.instructions = words::confirm_add(
                    &short(&candidate.channel.title),
                    &identity(candidate),
                    added(candidate),
                );
                if !busy && !added(candidate) {
                    self.button(
                        words::ADD,
                        Role::Add,
                        Effect::Subscribe(candidate.channel.clone()),
                    );
                }
                if let Some(found) = previous {
                    return Page::Matches(found.clone());
                }
            }
            _ => unreachable!(),
        }
        Page::Channels(0)
    }
}
