//! Local calendar reads. Event identities belong to a calendar and calendar identities to an account.
pub use hyperbox_core::contract::calendar::{
    CalendarCheckpoint, CalendarCursor, CalendarRange, CalendarUpdate, Coverage, Details, Guest,
    RemoteEvent, When,
};
use hyperbox_core::contract::{Error, Result, model::AccountId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::calendar_items::{self, EVENT_ID, REMOVED, Row};
use crate::calendar_series::{self, MasterRow};
use crate::{Db, SqliteStore, calendar_conflicts, codec};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Calendar {
    pub remote_id: String,
    pub writable: bool,
    pub primary: bool,
    pub id: i64,
    pub account: AccountId,
    pub name: String,
    pub shade: u8,
    /// The color the server gives the calendar (contract v15); `None`: it gives none.
    pub color: Option<String>,
    /// The person's own color for the calendar, kept on this computer only; `None`: the server's
    /// color, else the account's.
    pub pick: Option<CalendarPick>,
}

/// A color the person picked for a calendar in Hyperbox. It is never sent to the server.
#[derive(Clone, Debug, PartialEq)]
pub enum CalendarPick {
    /// The account's shade, also when the server gives a color.
    Account,
    /// A color as `oklch(L C H)`.
    Color(String),
}

impl CalendarPick {
    fn column(pick: Option<&Self>) -> Option<&str> {
        pick.map(|p| match p {
            Self::Account => "account",
            Self::Color(color) => color.as_str(),
        })
    }

    /// `oklch(L C H)` with L in 0..=1, C in 0..=0.4 (above every sRGB color) and H in 0..=360.
    fn well_formed(color: &str) -> bool {
        let numbers: Option<Vec<f64>> = color
            .strip_prefix("oklch(")
            .and_then(|c| c.strip_suffix(')'))
            .map(|c| c.split(' ').map(|n| n.parse().ok()).collect())
            .unwrap_or(None);
        matches!(numbers.as_deref(), Some(&[l, c, h])
            if (0.0..=1.0).contains(&l) && (0.0..=0.4).contains(&c) && (0.0..=360.0).contains(&h))
    }

    fn from_column(value: Option<String>) -> Option<Self> {
        value.map(|v| {
            if v == "account" {
                Self::Account
            } else {
                Self::Color(v)
            }
        })
    }
}

pub use hyperbox_core::contract::calendar::{CalendarEvent, CalendarSync, FailedCalendar};

impl SqliteStore {
    pub(crate) fn load_calendar_checkpoint(
        &self,
        account: AccountId,
    ) -> Result<Option<CalendarCheckpoint>> {
        self.conn
            .query_row(
                "SELECT state FROM calendar_checkpoints c JOIN accounts a ON a.id=c.account
            WHERE account=?1 AND generation=calendar_requested AND generation>calendar_applied",
                [account.0],
                |row| Ok(row.get::<_, codec::Json<CalendarCheckpoint>>(0)?.0),
            )
            .optional()
            .db()
    }

    pub(crate) fn stage_calendar_checkpoint(&mut self, cp: &CalendarCheckpoint) -> Result<bool> {
        let state = codec::json(cp)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .db()?;
        if cp.revision == 0 && cursors(&tx, cp.sync.account)? != cp.sync.cursors {
            return Ok(false);
        }
        let count = tx.execute("INSERT INTO calendar_checkpoints(account,generation,revision,state)
            SELECT id,?2,?3,?4 FROM accounts WHERE id=?1 AND calendar_requested=?2 AND calendar_applied<?2
            ON CONFLICT(account) DO UPDATE SET generation=excluded.generation, revision=excluded.revision,state=excluded.state
            WHERE (generation<excluded.generation AND excluded.revision=0)
               OR (generation=excluded.generation AND revision+1=excluded.revision)",
            params![cp.sync.account.0,cp.sync.generation,cp.revision,state]).db()?;
        tx.commit().db()?;
        Ok(count == 1)
    }

    /// Which of these reminders fired already (calendar.md CR5).
    pub fn fired_reminders(&self, reminders: &[String]) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT reminder FROM calendar_reminders_fired
                 WHERE reminder IN (SELECT value FROM json_each(?))",
            )
            .db()?;
        stmt.query_map([codec::json(&reminders)?], |r| r.get(0))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()
    }

    /// Notes that these reminders fired at `now_ms`, and forgets the marks of 30 days ago: a
    /// reminder that old belongs to an event that ended (a long all-day event keeps its mark
    /// while it lasts).
    pub fn mark_reminders_fired(&mut self, reminders: &[String], now_ms: i64) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        tx.execute(
            "INSERT OR IGNORE INTO calendar_reminders_fired (reminder, fired_ms)
             SELECT value, ?2 FROM json_each(?1)",
            params![codec::json(&reminders)?, now_ms],
        )
        .db()?;
        tx.execute(
            "DELETE FROM calendar_reminders_fired WHERE fired_ms < ?",
            [now_ms - 30 * 86_400_000],
        )
        .db()?;
        tx.commit().db()
    }

    /// The calendar as the last notification pass saw it: each event's state, and each
    /// calendar's horizon. Both opaque to the store.
    pub fn seen_calendar(&self) -> Result<SeenCalendar> {
        let mut events = self
            .conn
            .prepare_cached("SELECT event, state FROM calendar_seen")
            .db()?;
        let events = events
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        let mut horizons = self
            .conn
            .prepare_cached("SELECT calendar, horizon_ms FROM calendar_seen_horizons")
            .db()?;
        let horizons = horizons
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        Ok((events, horizons))
    }

    /// Replaces what the last notification pass saw, in one transaction.
    pub fn save_seen_calendar(
        &mut self,
        events: &[(i64, String)],
        horizons: &[(i64, i64)],
    ) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        tx.execute_batch("DELETE FROM calendar_seen; DELETE FROM calendar_seen_horizons;")
            .db()?;
        {
            let mut event = tx
                .prepare_cached("INSERT INTO calendar_seen (event, state) VALUES (?, ?)")
                .db()?;
            for (id, state) in events {
                event.execute(params![id, state]).db()?;
            }
            let mut horizon = tx
                .prepare_cached(
                    "INSERT INTO calendar_seen_horizons (calendar, horizon_ms) VALUES (?, ?)",
                )
                .db()?;
            for (calendar, ms) in horizons {
                horizon.execute(params![calendar, ms]).db()?;
            }
        }
        tx.commit().db()
    }

    pub fn workspace_draft(&self) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT draft FROM calendar_workspace_draft WHERE slot = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .db()
    }

    pub fn save_workspace_draft(&self, calendar: i64, draft: &str) -> Result<()> {
        if draft.is_empty() {
            self.conn
                .execute(
                    "DELETE FROM calendar_workspace_draft WHERE slot = 1 AND calendar = ?",
                    [calendar],
                )
                .db()?;
        } else {
            self.conn.execute(
                "INSERT INTO calendar_workspace_draft (slot, calendar, draft) VALUES (1, ?1, ?2)
                 ON CONFLICT(slot) DO UPDATE SET calendar = excluded.calendar, draft = excluded.draft",
                params![calendar, draft],
            ).db()?;
        }
        Ok(())
    }

    pub fn begin_calendar_sync(
        &mut self,
        account: AccountId,
        range: CalendarRange,
    ) -> Result<CalendarSync> {
        if range.start_ms >= range.end_ms || range.start_date >= range.end_date {
            return Err(Error::Invalid("Invalid calendar range".into()));
        }
        let tx = self.conn.transaction().db()?;
        let generation = tx
            .query_row(
                "UPDATE accounts SET calendar_requested = calendar_requested + 1
             WHERE id = ? RETURNING calendar_requested",
                [account.0],
                |row| row.get(0),
            )
            .optional()
            .db()?
            .ok_or_else(|| crate::account_not_found(account))?;
        let cursors = cursors(&tx, account)?;
        tx.commit().db()?;
        Ok(CalendarSync {
            window: false,
            account,
            generation,
            range,
            cursors,
        })
    }

    /// Apply a complete readable calendar list and its fully paged updates in one transaction
    /// (contract v15). A `Delta` update saves its items, removes its removed keys and publishes
    /// its cursor; a snapshot (`Window`, `Collection`) also removes the synced items of what it
    /// covers that this generation did not see. Rows with local state stay. Returns false when
    /// a concurrent writer advanced the cursors, finished a newer refresh or removed the
    /// account. No changes from this response become visible in those cases.
    pub fn apply_calendar_sync(
        &mut self,
        sync: &CalendarSync,
        calendars: &[CalendarUpdate],
    ) -> Result<bool> {
        self.apply_calendar_refresh(sync, calendars, &[])
    }

    /// [`Self::apply_calendar_sync`] when some calendars failed: they keep their events.
    pub fn apply_calendar_refresh(
        &mut self,
        sync: &CalendarSync,
        calendars: &[CalendarUpdate],
        failed: &[FailedCalendar],
    ) -> Result<bool> {
        let tx = self.conn.transaction().db()?;
        let applied = tx
            .execute(
                "UPDATE accounts SET calendar_applied = ?2
             WHERE id = ?1 AND calendar_applied < ?2 AND calendar_requested >= ?2
               AND (calendar_requested = ?2 OR (?3=0 AND NOT EXISTS (
                 SELECT 1 FROM calendar_checkpoints WHERE account=?1 AND generation=calendar_requested)))",
                params![sync.account.0, sync.generation, sync.window],
            )
            .db()?;
        if applied == 0 || cursors(&tx, sync.account)? != sync.cursors {
            return Ok(false);
        }
        let mut retained = Vec::with_capacity(calendars.len());
        for calendar in calendars {
            let info = &calendar.info;
            if calendar.coverage == Some(Coverage::Delta)
                && (sync.cursor(&info.remote_id).is_none() || calendar.cursor.is_none())
            {
                return Err(Error::Invalid("Calendar changes lack a cursor".into()));
            }
            let id = upsert_calendar(&tx, sync.account, info, calendar.shade)?;
            apply_changes(&tx, id, sync, calendar)?;
            retained.push(id);
        }
        for calendar in failed {
            let Some(id) = tx
                .query_row(
                    "SELECT id FROM calendars WHERE account = ? AND remote_id = ?",
                    params![sync.account.0, calendar.remote_id],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .db()?
            else {
                continue;
            };
            retained.push(id);
            if calendar.cursor_expired {
                tx.execute("DELETE FROM calendar_cursors WHERE calendar = ?", [id])
                    .db()?;
            }
        }
        tx.execute(
            "DELETE FROM calendars WHERE account = ? AND id NOT IN (SELECT calendar FROM calendar_actions) AND id NOT IN (SELECT value FROM json_each(?))",
            params![sync.account.0, codec::json(&retained)?],
        ).db()?;
        tx.execute(
            "DELETE FROM calendar_checkpoints WHERE account=? AND generation<=?",
            params![sync.account.0, sync.generation],
        )
        .db()?;
        tx.commit().db()?;
        Ok(true)
    }

    pub fn calendars(&self) -> Result<Vec<Calendar>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, account, name, shade, remote_id, writable, is_primary, color, picked_color FROM calendars ORDER BY account, id")
            .db()?;
        stmt.query_map([], |r| {
            Ok(Calendar {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                name: r.get(2)?,
                shade: r.get(3)?,
                remote_id: r.get(4)?,
                writable: r.get(5)?,
                primary: r.get(6)?,
                color: r.get(7)?,
                pick: CalendarPick::from_column(r.get(8)?),
            })
        })
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
    }

    /// The events that overlap the range, with their stable ids, in the order they were first
    /// saved; the occurrences of each series first. An item is keyed by its id (an item without
    /// a provider `instance`, CalDAV, is named by its uid); an occurrence
    /// of a master by an id made from the master's id and its RECURRENCE-ID
    /// (`calendar_series::occurrence_id`). Uses the overlap indexes for both representations
    /// (an `ORDER BY` would make SQLite scan the table); records ending at the boundary stay
    /// out.
    pub fn calendar_events(
        &self,
        start_ms: i64,
        end_ms: i64,
        start_date: &str,
        end_date: &str,
    ) -> Result<Vec<(i64, CalendarEvent)>> {
        // A master shows through its occurrences, a removed occurrence not at all, and a
        // server instance of a series with a master only while it holds a local change (D5).
        let mut stmt = self
            .conn
            .prepare_cached(&format!(
                "SELECT id, calendar, {EVENT_ID}, event FROM calendar_items i
                 WHERE ((ends_ms > ?1 AND starts_ms < ?2) OR (ends_date > ?3 AND starts_date < ?4))
                    AND state <> 'deleted' AND kind <> 'master' AND NOT {REMOVED}
                    AND NOT (kind = 'server_instance' AND state = 'synced' AND EXISTS(
                        SELECT 1 FROM calendar_items m WHERE m.calendar = i.calendar
                        AND m.kind = 'master' AND m.recurrence_id = ''
                        AND m.uid = coalesce(nullif(CASE WHEN json_valid(i.event) THEN
                            json_extract(i.event, '$.details.seriesId') END, ''), i.uid)))"
            ))
            .db()?;
        let mut events = stmt
            .query_map(params![start_ms, end_ms, start_date, end_date], |r| {
                let calendar = r.get(1)?;
                let event = r.get::<_, codec::Json<Row>>(3)?.0;
                Ok((r.get(0)?, event.event(calendar, r.get(2)?)))
            })
            .db()?
            .filter_map(|row| match row {
                Err(e) if unreadable(&e) => {
                    log::warn!("skipped an unreadable calendar event");
                    None
                }
                row => Some(row),
            })
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;
        events.sort_unstable_by_key(|(id, _)| *id);
        let mut occurrences = self.occurrences(start_ms, end_ms, start_date, end_date)?;
        occurrences.append(&mut events);
        Ok(occurrences)
    }

    /// The occurrences of masters that overlap the range and that no item hides
    /// (`calendar_series::HIDDEN`). The hiding rows are few (exceptions and local changes), so
    /// they are read once and checked here, and the scan of the cache stays a plain index scan.
    fn occurrences(
        &self,
        start_ms: i64,
        end_ms: i64,
        start_date: &str,
        end_date: &str,
    ) -> Result<Vec<(i64, CalendarEvent)>> {
        type Found = (
            i64,
            String,
            String,
            (Option<i64>, Option<i64>),
            (Option<String>, Option<String>),
        );
        // An occurrence ends at most its series' length after it starts, so the scan of the end
        // index stops that long after the range, not at the end of the cache. A master's own
        // times are its first occurrence; a day more covers a change of UTC offset and a
        // stretched length (a date range of February).
        let (longest_ms, longest_days): (Option<i64>, Option<i64>) = self
            .conn
            .prepare_cached(
                "SELECT max(json_extract(event, '$.when.timed.end')
                        - json_extract(event, '$.when.timed.start')),
                    max(julianday(json_extract(event, '$.when.allDay.end'))
                        - julianday(json_extract(event, '$.when.allDay.start')))
                 FROM calendar_items WHERE kind = 'master' AND json_valid(event)",
            )
            .db()?
            .query_row([], |r| {
                Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.map(|d| d as i64)))
            })
            .db()?;
        let last_end_ms = end_ms.saturating_add(longest_ms.unwrap_or(0).max(0) + 86_400_000);
        let last_days = longest_days.unwrap_or(0).max(0) + 1;
        let rows: Vec<Found> = self
            .conn
            .prepare_cached(
                "SELECT calendar, uid, recurrence_id, starts_ms, ends_ms, starts_date, ends_date
                 FROM calendar_occurrences
                 WHERE (ends_ms > ?1 AND ends_ms <= ?5 AND starts_ms < ?2)
                    OR (ends_date > ?3 AND ends_date <= date(?4, '+' || ?6 || ' days')
                        AND starts_date < ?4)",
            )
            .db()?
            .query_map(
                params![
                    start_ms,
                    end_ms,
                    start_date,
                    end_date,
                    last_end_ms,
                    last_days
                ],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        (r.get(3)?, r.get(4)?),
                        (r.get(5)?, r.get(6)?),
                    ))
                },
            )
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut keys = HashSet::new();
        let mut instances = HashSet::new();
        let mut hiding = self
            .conn
            .prepare_cached(
                "SELECT calendar, uid, recurrence_id, instance, kind = 'exception'
                 FROM calendar_items WHERE kind = 'exception' OR state <> 'synced'",
            )
            .db()?;
        for row in hiding
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })
            .db()?
        {
            let (calendar, uid, rid, instance, exception) = row.db()?;
            if !exception && let Some(instance) = instance {
                instances.insert((calendar, instance));
            }
            keys.insert((calendar, uid, rid));
        }
        // Each master's value is read once for all its occurrences.
        let mut read = self
            .conn
            .prepare_cached(
                "SELECT id, coalesce(instance, uid), event FROM calendar_items WHERE calendar = ?
                 AND uid = ? AND recurrence_id = '' AND kind = 'master' AND state <> 'deleted'",
            )
            .db()?;
        let mut masters: HashMap<(i64, String), Option<calendar_series::Master>> = HashMap::new();
        let mut events = Vec::with_capacity(rows.len());
        for (calendar, uid, rid, ms, days) in rows {
            let master = masters.entry((calendar, uid.clone())).or_insert_with(|| {
                read.query_row(params![calendar, uid], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get::<_, codec::Json<MasterRow>>(2)?.0,
                    ))
                })
                .map(|(id, instance, row)| calendar_series::Master {
                    id,
                    calendar,
                    uid: uid.clone(),
                    instance,
                    row,
                })
                .map_err(|e| {
                    if !matches!(e, rusqlite::Error::QueryReturnedNoRows) {
                        log::warn!("skipped an unreadable repeating event");
                    }
                })
                .ok()
            });
            let Some(master) = master else {
                continue;
            };
            if keys.contains(&(calendar, uid, rid.clone()))
                || instances.contains(&(calendar, format!("{}_{rid}", master.instance)))
            {
                continue;
            }
            let (Some(id), Some(when)) = (
                calendar_series::occurrence_id(master.id, &rid),
                master.when(ms, days),
            ) else {
                continue;
            };
            events.push((id, master.occurrence(&rid, when)));
        }
        events.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(*id));
        Ok(events)
    }

    pub fn save_calendar(
        &mut self,
        account: AccountId,
        info: &hyperbox_core::contract::calendar::CalendarInfo,
        shade: u8,
    ) -> Result<i64> {
        upsert_calendar(&self.conn, account, info, shade)
    }

    /// Keeps the person's color for a calendar (`None`: back to the server's color). Only this
    /// computer has it: sync never writes the column and no action sends it.
    pub fn set_calendar_pick(&mut self, calendar: i64, pick: Option<&CalendarPick>) -> Result<()> {
        if let Some(CalendarPick::Color(color)) = pick
            && !CalendarPick::well_formed(color)
        {
            return Err(Error::Invalid(
                "This color cannot be used for a calendar.".into(),
            ));
        }
        let changed = self
            .conn
            .execute(
                "UPDATE calendars SET picked_color = ? WHERE id = ?",
                params![CalendarPick::column(pick), calendar],
            )
            .db()?;
        if changed == 0 {
            return Err(Error::NotFound(
                "This calendar is no longer available.".into(),
            ));
        }
        Ok(())
    }

    /// The uid of every object of the local calendar `calendar`, in order.
    pub fn calendar_uids(&self, calendar: i64) -> Result<Vec<String>> {
        self.conn
            .prepare_cached("SELECT uid FROM calendar_objects WHERE calendar = ?1 ORDER BY uid")
            .and_then(|mut s| s.query_map([calendar], |r| r.get(0))?.collect())
            .db()
    }

    /// Look up the stored occurrence behind an event card before allowing an edit.
    pub fn calendar_event(&self, id: i64) -> Result<CalendarEvent> {
        let found = if id < 0 {
            calendar_series::by_id(&self.conn, id)?
        } else {
            self.conn
                .query_row(
                    &format!(
                        "SELECT calendar, {EVENT_ID}, event FROM calendar_items
                         WHERE id = ? AND state <> 'deleted' AND kind <> 'master'
                            AND NOT {REMOVED}"
                    ),
                    [id],
                    |r| {
                        Ok(r.get::<_, codec::Json<Row>>(2)?
                            .0
                            .event(r.get(0)?, r.get(1)?))
                    },
                )
                .optional()
                .db()?
        };
        found.ok_or_else(|| Error::NotFound("This event is no longer available.".into()))
    }

    pub fn save_calendar_events(&mut self, events: &[CalendarEvent]) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        for event in events {
            calendar_items::save(&tx, event)?;
        }
        tx.commit().db()
    }
}

/// One row whose values do not decode (a damaged details document, a wrong column type).
/// The query itself still works, so the other rows are kept.
pub(crate) fn unreadable(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
    )
}

pub(crate) fn cursors(
    db: &Connection,
    account: AccountId,
) -> Result<HashMap<String, CalendarCursor>> {
    db.prepare_cached(
        "SELECT c.remote_id, s.cursor FROM calendars c JOIN calendar_cursors s ON s.calendar = c.id
         WHERE c.account = ?",
    )
    .db()?
    .query_map([account.0], |r| Ok((r.get(0)?, CalendarCursor(r.get(1)?))))
    .db()?
    .collect::<rusqlite::Result<_>>()
    .db()
}

fn apply_changes(
    db: &Connection,
    id: i64,
    sync: &CalendarSync,
    update: &CalendarUpdate,
) -> Result<()> {
    // Rows with a queued action keep the local change until the action is done (ADR 0011).
    let pending: std::collections::HashSet<String> = db
        .prepare_cached("SELECT uid FROM calendar_action_rows WHERE calendar = ?")
        .db()?
        .query_map([id], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    // The provider's copy of a conflict follows the provider; the person's rows stay.
    calendar_conflicts::refresh(db, id, update)?;
    for object in &update.objects {
        calendar_items::save_object(db, id, object)?;
    }
    // The series whose master or exceptions this update changes: their occurrences are made
    // again for the range it read.
    let mut series: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for item in &update.items {
        series.insert(&item.key.uid);
        // The queue names an item that has no `instance` (CalDAV) by its event id.
        let named = item.instance.clone().unwrap_or_else(|| {
            calendar_items::event_id(&item.key.uid, item.key.recurrence_id.as_deref())
        });
        if pending.contains(&named) {
            continue;
        }
        calendar_items::save_item(db, id, item, sync.generation)?;
    }
    // A set that skipped objects did not name every live item: its sweep would remove events
    // the server still has. The removals it names still apply; the sweep waits for a set
    // with no skips.
    let swept = match update.coverage {
        _ if update.skipped > 0 => Vec::new(),
        Some(Coverage::Window) => {
            calendar_items::sweep(db, id, sync.generation, Some(&sync.range), sync.window)?
        }
        Some(Coverage::Collection) => calendar_items::sweep(db, id, sync.generation, None, true)?,
        Some(Coverage::Delta) | None => Vec::new(),
    };
    for key in &update.removed {
        series.insert(&key.uid);
        calendar_items::remove_key(db, id, key, sync.generation)?;
    }
    calendar_items::drop_empty_objects(db, id)?;
    for uid in series.into_iter().chain(swept.iter().map(String::as_str)) {
        calendar_series::expand(db, id, uid, &sync.range, sync.window)?;
    }
    if let Some(cursor) = &update.cursor {
        db.execute(
            "INSERT INTO calendar_cursors(calendar, cursor) VALUES(?, ?)
             ON CONFLICT(calendar) DO UPDATE SET cursor = excluded.cursor",
            params![id, cursor.0],
        )
        .db()?;
    }
    Ok(())
}

fn upsert_calendar(
    db: &Connection,
    account: AccountId,
    info: &hyperbox_core::contract::calendar::CalendarInfo,
    shade: u8,
) -> Result<i64> {
    db.prepare_cached(
        "INSERT INTO calendars(account, remote_id, name, shade, writable, is_primary, color)
         VALUES(?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(account, remote_id) DO UPDATE SET name = excluded.name,
            shade = excluded.shade, writable = excluded.writable,
            is_primary = excluded.is_primary, color = excluded.color
         RETURNING id",
    )
    .db()?
    .query_row(
        params![
            account.0,
            info.remote_id,
            info.name,
            shade,
            info.writable,
            info.primary,
            info.color
        ],
        |r| r.get(0),
    )
    .db()
}

/// Each event's state by id, and each calendar's horizon (`seen_calendar`).
pub type SeenCalendar = (Vec<(i64, String)>, Vec<(i64, i64)>);
