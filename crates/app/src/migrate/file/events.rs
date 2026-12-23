//! Puts the events of a file back into the calendars of an account: only the ones that no
//! calendar of the account has, and never one that would send an invitation.

use std::collections::HashSet;
use std::sync::Arc;

use hyperbox_core::contract::Result;
use hyperbox_core::contract::calendar::{
    CalendarInfo, CalendarObject, CalendarRange, CalendarSource, Scheduling, When, WriteResult,
};
use hyperbox_core::contract::model::CalendarBackend;
use hyperbox_core::contract::Error;
use hyperbox_migrate::file::EventRow;
use sha2::{Digest, Sha256};

use super::listing::patient;

const DAY: i64 = 86_400_000;

/// What became of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Back,
    /// A calendar of the account has it.
    Present,
    /// The provider does not take it, or it would tell its guests.
    LeftOut,
}

/// The calendars of one account, and every event they have in the time of the file's events.
pub struct Calendars {
    source: Arc<dyn CalendarSource>,
    /// The provider makes its own ids: an event gets an id made from its uid.
    own_ids: bool,
    list: Vec<CalendarInfo>,
    known: HashSet<String>,
}

/// An event of a file under the id it gets here.
pub struct Wanted {
    row: EventRow,
    object: CalendarObject,
    request: String,
}

impl Calendars {
    /// Reads every calendar of the account in `window`.
    pub async fn read(
        source: Arc<dyn CalendarSource>,
        backend: &CalendarBackend,
        window: &CalendarRange,
    ) -> Result<Self> {
        let list = patient(|| source.calendars()).await?;
        let mut known = HashSet::new();
        for calendar in &list {
            let mut from = None;
            loop {
                let ask = || source.changes(&calendar.remote_id, window, from.as_ref());
                let page = patient(ask).await?;
                known.extend(page.objects.iter().map(|o| uid_mark(&o.uid)));
                known.extend(page.items.iter().map(|i| uid_mark(&i.key.uid)));
                known.extend((page.items.iter()).map(|i| mark(&i.event.title, &i.event.when)));
                if !page.more {
                    break;
                }
                if from.as_ref() == Some(&page.cursor) {
                    return Err(Error::Server {
                        message: "The server repeated a page of the calendar.".into(),
                        retry_after: None,
                    });
                }
                from = Some(page.cursor);
            }
        }
        Ok(Self {
            own_ids: !matches!(backend, CalendarBackend::CalDav { .. }),
            source,
            list,
            known,
        })
    }

    /// Puts `row` back, when no calendar has it. An error is one that a later try can fix; the
    /// same request then changes nothing twice.
    pub async fn put(&mut self, row: EventRow, address: &str) -> Result<Outcome> {
        let Some(wanted) = Wanted::new(row, self.own_ids, address) else {
            return Ok(Outcome::LeftOut);
        };
        let marks = wanted.marks();
        if marks.iter().any(|m| self.known.contains(m)) {
            return Ok(Outcome::Present);
        }
        let sends = matches!(
            self.source.capabilities().scheduling,
            Scheduling::Provider | Scheduling::Server
        );
        let master = wanted.object.master.as_ref();
        let guests = (master.iter().copied().chain(&wanted.object.overrides))
            .any(|i| !i.event.details.guests.is_empty());
        let Some(calendar) = self.place(&wanted.row) else {
            return Ok(Outcome::LeftOut);
        };
        if sends && guests {
            return Ok(Outcome::LeftOut);
        }
        let put = || {
            (self.source).put(&calendar.remote_id, &wanted.object, None, &wanted.request)
        };
        let outcome = match patient(put).await {
            Ok(WriteResult::Applied(_)) => Outcome::Back,
            Ok(WriteResult::Conflict(_)) => Outcome::Present,
            Err(Error::Rejected(why) | Error::Invalid(why) | Error::NotFound(why)) => {
                log::warn!("an event of the file was not put back: {why}");
                Outcome::LeftOut
            }
            Err(e) => return Err(e),
        };
        self.known.extend(marks);
        Ok(outcome)
    }

    /// The calendar with the event's name for it, else the main one.
    fn place(&self, row: &EventRow) -> Option<&CalendarInfo> {
        let can = || self.list.iter().filter(|c| c.writable);
        (can().find(|c| c.primary && row.main))
            .or_else(|| can().find(|c| c.name == row.calendar))
            .or_else(|| can().find(|c| c.primary))
            .or_else(|| can().next())
    }
}

impl Wanted {
    fn new(row: EventRow, own_ids: bool, address: &str) -> Option<Self> {
        let request: String = Sha256::digest(row.uid.as_bytes())[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let uid = if own_ids { &request } else { &row.uid };
        let object = hyperbox_sync::calendar::from_ics(&row.ics, uid, address)?;
        let named = !object.master.as_ref()?.event.title.trim().is_empty();
        if own_ids && !named {
            return None;
        }
        Some(Self {
            object,
            request,
            row,
        })
    }

    fn marks(&self) -> Vec<String> {
        let mut marks = vec![uid_mark(&self.row.uid), uid_mark(&self.object.uid)];
        marks.extend((self.object.master.iter()).map(|m| mark(&m.event.title, &m.event.when)));
        marks
    }
}

fn uid_mark(uid: &str) -> String {
    format!("uid:{uid}")
}

/// A provider gives an event that was copied by hand another uid: the same title at the same
/// time is the same event for the person.
fn mark(title: &str, when: &When) -> String {
    let title = title.trim().to_lowercase();
    match when {
        When::Timed { start, end, .. } => format!("at:{start}:{end}:{title}"),
        When::AllDay { start, end } => format!("on:{start}:{end}:{title}"),
    }
}

/// The time to look at for `rows`: from the first event to the last one, and the two years from
/// `now` where a series can have its occurrences. At most `YEARS` back: a series that began
/// before shows its occurrences later.
pub fn window(rows: &[EventRow], now_ms: i64) -> CalendarRange {
    const YEARS: i64 = 5 * 366 * DAY;
    let (mut first, mut last) = (now_ms - 366 * DAY, now_ms + 2 * 366 * DAY);
    for row in rows {
        let object = hyperbox_sync::calendar::from_ics(&row.ics, "window", "");
        let Some(master) = object.and_then(|o| o.master) else {
            continue;
        };
        let (start, end) = match &master.event.when {
            When::Timed { start, end, .. } => (*start, *end),
            When::AllDay { start, end } => match (date_ms(start), date_ms(end)) {
                (Some(start), Some(end)) => (start, end),
                _ => continue,
            },
        };
        first = first.min(start);
        last = last.max(end);
    }
    let first = first.max(now_ms - YEARS) - DAY;
    let last = last.min(now_ms + YEARS) + DAY;
    CalendarRange {
        start_ms: first,
        end_ms: last,
        start_date: date(first),
        end_date: date(last),
    }
}

fn date_ms(date: &str) -> Option<i64> {
    let date: jiff::civil::Date = date.parse().ok()?;
    let start = date.to_zoned(jiff::tz::TimeZone::UTC).ok()?;
    Some(start.timestamp().as_millisecond())
}

fn date(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .unwrap_or_default()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .to_string()
}
