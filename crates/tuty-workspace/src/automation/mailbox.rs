use std::collections::{HashMap, HashSet, VecDeque};

use tuty_protocol::{ErrorCode, Message, MessageBatch, MessageId, SessionId};

const MAX_MESSAGES: usize = 256;
const MAX_PENDING_BYTES: usize = 1024 * 1024;
const BATCH_SIZE: usize = 32;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct Inbox {
    messages: VecDeque<Message>,
    bytes: usize,
}

#[derive(Default)]
pub(crate) struct Mailboxes(HashMap<SessionId, Inbox>);

impl Mailboxes {
    pub(crate) fn enqueue(&mut self, message: Message) -> Result<(), ErrorCode> {
        let inbox = self.0.entry(message.to).or_default();
        let size = message.body.len();
        if inbox.messages.len() == MAX_MESSAGES || inbox.bytes + size > MAX_PENDING_BYTES {
            return Err(ErrorCode::QueueFull);
        }
        inbox.messages.push_back(message);
        inbox.bytes += size;
        Ok(())
    }

    pub(crate) fn read(&self, session: SessionId) -> MessageBatch {
        let inbox = self.0.get(&session);
        MessageBatch {
            messages: inbox
                .into_iter()
                .flat_map(|inbox| &inbox.messages)
                .take(BATCH_SIZE)
                .cloned()
                .collect(),
            remaining: inbox.map_or(0, |inbox| inbox.messages.len().saturating_sub(BATCH_SIZE)),
            acked: None,
        }
    }

    pub(crate) fn take(&mut self, session: SessionId) -> MessageBatch {
        let mut batch = self.read(session);
        let ids = batch
            .messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>();
        batch.acked = Some(self.acknowledge(session, &ids));
        batch
    }

    pub(crate) fn acknowledge(&mut self, session: SessionId, ids: &[MessageId]) -> Vec<MessageId> {
        let Some(inbox) = self.0.get_mut(&session) else {
            return Vec::new();
        };
        let ids = ids.iter().copied().collect::<HashSet<_>>();
        let mut removed = Vec::new();
        inbox.messages.retain(|message| {
            if ids.contains(&message.id) {
                inbox.bytes -= message.body.len();
                removed.push(message.id);
                false
            } else {
                true
            }
        });
        if inbox.messages.is_empty() {
            self.remove(session);
        }
        removed
    }

    pub(crate) fn pending(&self, session: SessionId) -> Option<usize> {
        self.0.get(&session).map(|inbox| inbox.messages.len())
    }

    pub(crate) fn remove(&mut self, session: SessionId) -> bool {
        self.0.remove(&session).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_preserves_fifo_and_acknowledging_releases_capacity() {
        let mut mailboxes = Mailboxes::default();
        let session = SessionId::new();
        let messages: Vec<_> = (0..MAX_PENDING_BYTES / MAX_MESSAGE_BYTES)
            .map(|_| Message {
                id: MessageId::new(),
                from: None,
                to: session,
                body: "x".repeat(MAX_MESSAGE_BYTES),
            })
            .collect();
        for message in &messages {
            mailboxes.enqueue(message.clone()).unwrap();
        }
        let another = Message {
            id: MessageId::new(),
            from: None,
            to: session,
            body: "another".into(),
        };
        assert_eq!(
            mailboxes.enqueue(another.clone()),
            Err(ErrorCode::QueueFull)
        );
        let first = messages[0].id;
        assert_eq!(mailboxes.read(session).messages[0].id, first);
        assert!(mailboxes.acknowledge(SessionId::new(), &[first]).is_empty());
        assert_eq!(mailboxes.acknowledge(session, &[first, first]), [first]);
        assert!(mailboxes.acknowledge(session, &[first]).is_empty());
        assert_eq!(mailboxes.read(session).messages[0].id, messages[1].id);
        mailboxes.enqueue(another).unwrap();
    }
}
