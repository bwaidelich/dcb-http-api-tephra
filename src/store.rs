//! Tephra, in the terms of the DCB HTTP API.
//!
//! Tephra knows positions from 1 without gaps, conditional appends, reading in
//! both directions and subscriptions. An event of Tephra is a type, tags and
//! bytes. There is no room for an id, metadata or a content type, so events
//! that have one are refused.

use std::sync::Arc;
use std::time::Duration;

use dcb_http_gateway::{
    AppendCondition, Capabilities, Event, EventStore, Page, Position, Query, QueryItem, Selection, SequencedEvent,
    StoreError, Subscription,
};
use futures_util::{Stream, StreamExt, stream};
use tephra_client as tephra;
use tephra_client::{ClientError, ErrorCode, SubEvent};
use tokio::sync::mpsc::{self, error::TrySendError};

use crate::connection::{BULK_SOCKETS, ClientFailure, Connections, Target};

/// A page of large events ends early, so that it fits into memory.
const PAGE_BYTES: usize = 16 * 1024 * 1024;

/// How many events a subscription fetches at once while it catches up.
const SUBSCRIPTION_PAGE: u32 = 500;

/// How many new events wait for a slow subscriber.
const SUBSCRIPTION_BUFFER: usize = 256;

/// How often an append is tried if Tephra asks to try again.
const APPEND_ATTEMPTS: u32 = 10;

#[derive(Clone)]
pub struct Tephra(Arc<Connections>);

impl Tephra {
    pub async fn connect(target: Target) -> Result<Self, StoreError> {
        let connections = Connections::new(target);
        connections.get().await?;
        Ok(Self(Arc::new(connections)))
    }

    async fn stats(&self) -> Result<tephra::Stats, StoreError> {
        let connection = self.0.get().await?;
        Ok(connection.answer(connection.client.stats()).await?)
    }

    async fn select(&self, query: tephra::Query, selection: Selection) -> Result<Page, StoreError> {
        let Selection { after, backwards, limit, .. } = selection;
        let connection = self.0.get().await?;
        let client = &connection.client;
        // One more than asked for tells whether there are more.
        let count = Some(u64::from(limit) + 1);
        let page = async {
            let mut events = if backwards {
                let before = after.map_or(tephra::Position::MAX, |after| tephra::Position::new(after.0));
                client.read_back(query, before, count).await
            } else {
                client.read(query, start(after), count).await
            };
            let mut page = Page::default();
            let mut bytes = 0;
            while let Some(event) = events.next().await {
                let event = event?;
                if page.events.len() == limit as usize || bytes >= PAGE_BYTES {
                    page.more = true;
                    break;
                }
                bytes += event.event().payload().len();
                page.events.push(sequenced(event));
            }
            Ok(page)
        };
        Ok(connection.answer(page).await?)
    }

    /// New events after the position, as Tephra sends them.
    async fn live(
        &self,
        query: &tephra::Query,
        after: Option<Position>,
    ) -> Result<impl Stream<Item = Result<SubEvent, ClientError>> + Unpin + use<>, StoreError> {
        let connection = self.0.get().await?;
        // Each try uses the next socket, and one may have all the
        // subscriptions that Tephra allows while another has not.
        for _ in 0..BULK_SOCKETS {
            let first = async {
                let mut events = connection.client.subscribe(query.clone(), start(after)).await;
                let first = events.next().await.unwrap_or(Err(ClientError::UnexpectedEof))?;
                Ok((first, events))
            };
            match connection.answer(first).await {
                Ok((first, events)) => return Ok(stream::iter([Ok(first)]).chain(events)),
                Err(ClientFailure::Error(ClientError::Server { code: ErrorCode::BadRequest, .. })) => {}
                Err(failure) => return Err(failure.into()),
            }
        }
        Err(StoreError::Unavailable("Tephra allows no further subscriptions".into()))
    }

    /// Sends events to a subscriber until it is gone or something fails.
    ///
    /// Tephra's client buffers without a limit. So past events are read page by
    /// page, at the pace of the subscriber, and so are new ones if the
    /// subscriber does not keep up.
    async fn feed(
        &self,
        query: tephra::Query,
        mut after: Option<Position>,
        mut page: Page,
        subscriber: &mpsc::Sender<Result<SequencedEvent, StoreError>>,
    ) -> Result<(), StoreError> {
        loop {
            loop {
                for event in page.events {
                    after = Some(event.position);
                    if subscriber.send(Ok(event)).await.is_err() {
                        return Ok(());
                    }
                }
                if !page.more {
                    break;
                }
                page = self.select(query.clone(), following(after)).await?;
            }
            let mut live = self.live(&query, after).await?;
            loop {
                let event = tokio::select! {
                    () = subscriber.closed() => return Ok(()),
                    event = live.next() => event.unwrap_or(Err(ClientError::UnexpectedEof)),
                };
                let event = match event.map_err(ClientFailure::Error)? {
                    SubEvent::Event(event) => sequenced(event),
                    SubEvent::CaughtUp(_) => continue,
                };
                let position = event.position;
                match subscriber.try_send(Ok(event)) {
                    Ok(()) => after = Some(position),
                    Err(TrySendError::Full(_)) => break,
                    Err(TrySendError::Closed(_)) => return Ok(()),
                }
            }
            drop(live);
            page = self.select(query.clone(), following(after)).await?;
        }
    }
}

impl EventStore for Tephra {
    const NAME: &'static str = "Tephra";
    /// Without ids, a repeated append cannot be recognised.
    const CAPABILITIES: Capabilities = Capabilities { idempotent_append: false, read_backwards: true, subscribe: true };

    async fn version(&self) -> Option<String> {
        self.stats().await.ok().map(|stats| stats.version)
    }

    /// Positions start at 1 and have no gaps, so the number of events is the
    /// position of the last.
    async fn head(&self) -> Result<Option<Position>, StoreError> {
        let count = self.stats().await?.event_count;
        Ok((count > 0).then_some(Position(count)))
    }

    async fn read(&self, mut selection: Selection) -> Result<Page, StoreError> {
        let query = to_query(selection.query.take())?;
        self.select(query, selection).await
    }

    async fn append(&self, events: Vec<Event>, condition: Option<AppendCondition>) -> Result<Position, StoreError> {
        let events = events.into_iter().map(to_event).collect::<Result<Vec<_>, _>>()?;
        let condition = match condition {
            Some(AppendCondition { fail_if_events_match, after }) => {
                let after = tephra::Position::new(after.map_or(0, |after| after.0));
                Some(tephra::AppendCondition::new(to_query(Some(fail_if_events_match))?).after(after))
            }
            None => None,
        };
        let mut attempt = 1;
        loop {
            let connection = self.0.get().await?;
            match connection.answer(connection.client.append(events.clone(), condition.clone())).await {
                Ok(appended) => return Ok(Position(appended.last.get())),
                // Tephra commits several appends at once and compares them only
                // roughly. Whether they really conflict, it can tell after that.
                Err(ClientFailure::Error(ClientError::Server { retryable: true, .. })) if attempt < APPEND_ATTEMPTS => {
                    tokio::time::sleep(Duration::from_millis(1 << attempt)).await;
                    attempt += 1;
                }
                Err(failure) => return Err(failure.into()),
            }
        }
    }

    async fn subscribe(&self, query: Option<Query>, after: Option<Position>) -> Result<Subscription, StoreError> {
        let query = to_query(query)?;
        // Now, so that a wrong request is answered with an error, not a stream.
        let first = self.select(query.clone(), following(after)).await?;
        let (subscriber, events) = mpsc::channel(SUBSCRIPTION_BUFFER);
        let store = self.clone();
        tokio::spawn(async move {
            if let Err(error) = store.feed(query, after, first, &subscriber).await {
                let _ = subscriber.send(Err(error)).await;
            }
        });
        Ok(stream::unfold(events, async |mut events| Some((events.recv().await?, events))).boxed())
    }
}

/// The next events of a subscription.
fn following(after: Option<Position>) -> Selection {
    Selection { query: None, after, backwards: false, limit: SUBSCRIPTION_PAGE }
}

/// Where to start forwards. Tephra adds one, which the last number does not
/// survive.
fn start(after: Option<Position>) -> tephra::Position {
    tephra::Position::new(after.map_or(0, |after| after.0.min(u64::MAX - 1)))
}

fn to_query(query: Option<Query>) -> Result<tephra::Query, StoreError> {
    match query {
        None | Some(Query::All) => Ok(tephra::Query::all()),
        Some(Query::Items(items)) => {
            Ok(tephra::Query::items(items.into_iter().map(to_item).collect::<Result<Vec<_>, _>>()?))
        }
    }
}

fn to_item(QueryItem { types, mut tags }: QueryItem) -> Result<tephra::QueryItem, StoreError> {
    let types = types.into_iter().map(tephra::EventType::new).collect::<Result<Vec<_>, _>>().map_err(name_error)?;
    // To ask for a tag twice is the same as once, but Tephra refuses it.
    tags.sort_unstable();
    tags.dedup();
    let tags = tags.into_iter().map(tephra::Tag::new).collect::<Result<Vec<_>, _>>().map_err(name_error)?;
    let tags = tephra::Tags::new(tags).map_err(|error| StoreError::Invalid(error.to_string()))?;
    Ok(tephra::QueryItem::new(types, tags))
}

fn name_error(error: tephra::NameError) -> StoreError {
    match error {
        tephra::NameError::TooLong { .. } => StoreError::TooLarge(error.to_string()),
        tephra::NameError::Empty { .. } => StoreError::Invalid(error.to_string()),
    }
}

/// Refuses what Tephra has no room for.
fn to_event(event: Event) -> Result<tephra::Event, StoreError> {
    let Event { event_type, tags, data, id, content_type, metadata } = event;
    let refused = |what| Err(StoreError::Invalid(format!("Tephra cannot store {what}")));
    if id.is_some() {
        return refused("the id of an event");
    }
    if !metadata.is_empty() {
        return refused("the metadata of an event");
    }
    let default = if std::str::from_utf8(&data).is_ok() { "application/json" } else { "application/octet-stream" };
    if content_type.is_some_and(|content_type| content_type != default) {
        return refused(&format!("a content type, so only the default {default} is possible"));
    }
    tephra::Event::new(event_type, tags, data).map_err(|error| match error {
        tephra::BuildError::Name(error) => name_error(error),
        tephra::BuildError::Tags(error) => StoreError::Invalid(error.to_string()),
    })
}

fn sequenced(sequenced: tephra::SequencedEvent) -> SequencedEvent {
    let event = sequenced.event();
    SequencedEvent {
        position: Position(sequenced.position().get()),
        recorded_at: None,
        event: Event {
            event_type: event.event_type().into(),
            tags: event.tags().map(Into::into).collect(),
            data: event.payload().to_vec(),
            id: None,
            content_type: None,
            metadata: Default::default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(data: &[u8]) -> Event {
        Event {
            event_type: "T".into(),
            tags: vec!["b".into(), "a".into()],
            data: data.into(),
            id: None,
            content_type: None,
            metadata: Default::default(),
        }
    }

    fn refused(event: Event) -> bool {
        matches!(to_event(event), Err(StoreError::Invalid(_)))
    }

    #[test]
    fn only_default_content_types_are_accepted() {
        let with = |data, content_type: &str| Event { content_type: Some(content_type.into()), ..event(data) };
        assert!(!refused(with(b"{}", "application/json")));
        assert!(!refused(with(b"\xff", "application/octet-stream")));
        assert!(refused(with(b"{}", "application/octet-stream")));
        assert!(refused(with(b"\xff", "application/json")));
        assert!(refused(with(b"{}", "text/plain")));
    }

    #[test]
    fn what_tephra_cannot_store_is_refused() {
        assert!(!refused(event(b"")));
        assert!(refused(Event { id: Some("1".into()), ..event(b"") }));
        assert!(refused(Event { metadata: [("a".into(), "b".into())].into(), ..event(b"") }));
        assert!(refused(Event { tags: vec!["a".into(), "a".into()], ..event(b"") }));
        assert!(refused(Event { tags: vec![String::new()], ..event(b"") }));
        let long = Event { tags: vec!["a".repeat(65536)], ..event(b"") };
        assert!(matches!(to_event(long), Err(StoreError::TooLarge(_))));
    }

    #[test]
    fn a_query_may_repeat_a_tag() {
        let item = |tags: &[&str]| QueryItem { types: vec![], tags: tags.iter().map(|tag| tag.to_string()).collect() };
        assert_eq!(to_item(item(&["b", "a", "b"])).unwrap(), to_item(item(&["a", "b"])).unwrap());
    }
}
