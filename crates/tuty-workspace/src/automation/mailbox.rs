use std::collections::{HashMap, HashSet, VecDeque};

use std::time::{SystemTime, UNIX_EPOCH};
use tuty_protocol::{ErrorCode, Message, MessageBatch, MessageId, SessionId};

const MAX_MESSAGES: usize = 256;
const MAX_PENDING_BYTES: usize = 1024 * 1024;
const BATCH_SIZE: usize = 32;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct Inbox {
    messages: VecDeque<(Message, u64)>,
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
        let queued_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        inbox.messages.push_back((message, queued_at));
        inbox.bytes += size;
        Ok(())
    }

    pub(crate) fn read(&self, session: SessionId) -> MessageBatch {
        self.peek(session, BATCH_SIZE)
    }

    pub(crate) fn read_all(&self, session: SessionId) -> MessageBatch {
        self.peek(session, MAX_MESSAGES)
    }

    fn peek(&self, session: SessionId, limit: usize) -> MessageBatch {
        let inbox = self.0.get(&session);
        let batch = inbox
            .into_iter()
            .flat_map(|inbox| &inbox.messages)
            .take(limit);
        MessageBatch {
            queued_at: batch
                .clone()
                .map(|(message, time)| (message.id, *time))
                .collect(),
            messages: batch.map(|(message, _)| message.clone()).collect(),
            remaining: inbox.map_or(0, |inbox| inbox.messages.len().saturating_sub(limit)),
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
        inbox.messages.retain(|(message, _)| {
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
    fn full_peek_fits_one_frame_and_preserves_the_default_batch() {
        let mut mailboxes = Mailboxes::default();
        let session = SessionId::new();
        let mut ids = Vec::new();
        for _ in 0..MAX_MESSAGES {
            let id = MessageId::new();
            ids.push(id);
            mailboxes
                .enqueue(Message {
                    id,
                    from: Some(SessionId::new()),
                    to: session,
                    // A control byte expands to six bytes in the JSON frame.
                    body: "\0".repeat(MAX_PENDING_BYTES / MAX_MESSAGES),
                })
                .unwrap();
        }
        let snapshot = mailboxes.read_all(session);
        assert_eq!(snapshot.remaining, 0);
        assert_eq!(snapshot.acked, None);
        assert_eq!(snapshot.queued_at.len(), MAX_MESSAGES);
        assert!(
            snapshot
                .messages
                .iter()
                .map(|m| m.id)
                .eq(ids.iter().copied())
        );
        let bytes = serde_json::to_vec(&tuty_protocol::Response::Messages(snapshot)).unwrap();
        assert!(bytes.len() <= tuty_protocol::MAX_RESPONSE_FRAME);
        let batch = mailboxes.take(session);
        assert_eq!(batch.acked.unwrap(), &ids[..32]);
        assert_eq!(batch.remaining, MAX_MESSAGES - 32);
        assert_eq!(mailboxes.pending(session), Some(MAX_MESSAGES - 32));
    }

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
        let batch = mailboxes.read(session);
        assert_eq!(batch.messages[0].id, first);
        assert!(batch.queued_at[&first] > 0);
        assert_eq!(batch.queued_at, mailboxes.read(session).queued_at);
        assert!(mailboxes.acknowledge(SessionId::new(), &[first]).is_empty());
        assert_eq!(mailboxes.acknowledge(session, &[first, first]), [first]);
        assert!(mailboxes.acknowledge(session, &[first]).is_empty());
        assert_eq!(mailboxes.read(session).messages[0].id, messages[1].id);
        assert!(!mailboxes.read(session).queued_at.contains_key(&first));
        mailboxes.enqueue(another).unwrap();
    }
}
