use std::collections::VecDeque;

use crate::events::Event;

#[derive(Debug, Default)]
pub struct EventQueue {
    queue: VecDeque<Event>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            queue: VecDeque::with_capacity(capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn enqueue(&mut self, event: Event) {
        match &event {
            Event::UpdateFormations { .. } => {
                // Keep only the latest formation sync in a queued burst.
                self.queue
                    .retain(|queued| !matches!(queued, Event::UpdateFormations { .. }));
            }
            Event::QuestConditionStateChanged => {
                // Re-evaluate quest conditions once at the latest queued point.
                self.queue
                    .retain(|queued| !matches!(queued, Event::QuestConditionStateChanged));
            }
            _ => {}
        }
        self.queue.push_back(event);
    }

    pub fn enqueue_best_effort(&mut self, event: Event) {
        self.enqueue(event);
    }

    pub fn dequeue(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    pub fn drain_all(&mut self) -> impl Iterator<Item = Event> + '_ {
        self.queue.drain(..)
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_coalesces_duplicate_formations_and_condition_refresh() {
        let mut q = EventQueue::new();
        q.enqueue(Event::UpdateFormations {
            player_id: 1,
            formation_id: 0,
            role_ids: vec![],
        });
        q.enqueue(Event::QuestConditionStateChanged);
        q.enqueue(Event::PlayerCharacterKilled { entity_id: 10 });
        q.enqueue(Event::UpdateFormations {
            player_id: 1,
            formation_id: 0,
            role_ids: vec![],
        });
        q.enqueue(Event::QuestConditionStateChanged);

        assert_eq!(q.len(), 3);
        assert!(matches!(q.dequeue(), Some(Event::PlayerCharacterKilled { entity_id: 10 })));
        assert!(matches!(q.dequeue(), Some(Event::UpdateFormations { .. })));
        assert!(matches!(q.dequeue(), Some(Event::QuestConditionStateChanged)));
    }
}
