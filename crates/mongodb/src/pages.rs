use crate::{Error, bounded};
use datastratum_core::{MONGO_MAX_PAGE_BYTES, MONGO_MAX_PAGE_ROWS, MongoPageEnd};
use mongodb::{
    Cursor,
    bson::{RawDocument, RawDocumentBuf},
};

pub(super) enum Record<T> {
    Value(T, usize),
    Stop(MongoPageEnd),
}

struct Native<T> {
    cursor: Cursor<RawDocumentBuf>,
    next: Option<(T, usize)>,
}

enum Position<T> {
    Active(Box<Native<T>>),
    End(MongoPageEnd),
    Failed(Error),
}

pub(super) struct Pages<T>(Position<T>);

impl<T> Pages<T> {
    pub(super) fn new(cursor: Cursor<RawDocumentBuf>) -> Self {
        Self(Position::Active(Box::new(Native { cursor, next: None })))
    }

    pub(super) async fn read(
        &mut self,
        limit: u16,
        project: fn(&RawDocument) -> Result<Record<T>, Error>,
    ) -> Result<(Vec<T>, MongoPageEnd), Error> {
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(Error::PageLimit);
        }
        match self.0 {
            Position::End(end) => return Ok((Vec::new(), end)),
            Position::Failed(error) => return Err(error),
            Position::Active(_) => (),
        }
        // An externally dropped page future must not expose a cursor advanced
        // past documents its caller never received.
        let Position::Active(mut native) =
            std::mem::replace(&mut self.0, Position::Failed(Error::Interrupted))
        else {
            unreachable!()
        };
        let result = bounded(native.read(usize::from(limit), project)).await;
        self.0 = match &result {
            Ok((_, MongoPageEnd::More)) => Position::Active(native),
            Ok((_, end)) => Position::End(*end),
            Err(error) => Position::Failed(*error),
        };
        result
    }
}

impl<T> Pages<T> {
    /// One page with no client time limit. The caller cancels on the server.
    pub(super) async fn read_unbounded(
        self,
        limit: u16,
        project: fn(&RawDocument) -> Result<Record<T>, Error>,
    ) -> Result<(Vec<T>, MongoPageEnd), Error> {
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(Error::PageLimit);
        }
        match self.0 {
            Position::Active(mut native) => native.read(usize::from(limit), project).await,
            Position::End(end) => Ok((Vec::new(), end)),
            Position::Failed(error) => Err(error),
        }
    }
}

impl<T> Native<T> {
    async fn read(
        &mut self,
        limit: usize,
        project: fn(&RawDocument) -> Result<Record<T>, Error>,
    ) -> Result<(Vec<T>, MongoPageEnd), Error> {
        let mut rows = Vec::with_capacity(limit);
        let mut bytes = 2; // '[' and ']'
        loop {
            let (value, size) = if let Some(next) = self.next.take() {
                next
            } else {
                if !self.cursor.advance().await? {
                    return Ok((rows, MongoPageEnd::Exhausted));
                }
                match project(self.cursor.current())? {
                    Record::Value(value, size) => (value, size),
                    Record::Stop(end) => return Ok((rows, end)),
                }
            };
            let next_bytes = bytes + usize::from(!rows.is_empty()) + size;
            if rows.len() == limit || next_bytes > MONGO_MAX_PAGE_BYTES {
                self.next = Some((value, size));
                return Ok((rows, MongoPageEnd::More));
            }
            bytes = next_bytes;
            rows.push(value);
        }
    }
}
