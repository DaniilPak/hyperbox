//! The object builder (docs/adr/0016 D5, D6): one iCalendar object from its item rows,
//! and an action on it as whole-object writes through `hyperbox_ical::scope`, the same for
//! every backend; the new object of a create. Pure; the drain calls it.
//!
//! A uid with a master is a series: its exceptions are its overrides, and server instances
//! of it are rows of older reads, left out (D5). A uid known only by server instances (Google
//! before series masters, a Graph pattern the converter does not map) has no rules to edit: `This`
//! changes the instance that its `instance` names, `All` goes to the series by `handle`, and
//! `Following` is refused.
//!
//! The rows hold provider values that an iCalendar event has no place for (the instance id,
//! the etag, the role, the video room). An edited event takes them from the row it came from,
//! and a guest list that the action did not change stays the row's own list.
use hyperbox_core::contract::calendar::{
    CalendarItem, CalendarObject, CalendarRange, Change, ConferenceKind, ConferenceState, Details,
    Event, Guest, GuestStatus, ItemKey, ItemKind, NewEvent, ObjectInfo, Occurrence, Recurrence,
    Role, RoomState, Rsvp, Scope, When,
};
use hyperbox_core::contract::store::{ObjectCopy, Store};
use hyperbox_core::contract::{Error, Result};
use hyperbox_ical as ical;
use hyperbox_ical::itip::Target;
use hyperbox_ical::scope::{Action, ObjectEdit};
use std::collections::HashSet;

/// One write of an action, in the order to write them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// The object after the action, over the stored copy. A per-instance API finds what to
    /// patch from the stored copy: the master, an override, or a server instance by its
    /// `instance`.
    Put(CalendarObject),
    /// A new object: the series that a `Following` split starts.
    Create(CalendarObject),
    /// The object goes.
    Delete {
        uid: String,
        handle: String,
        revision: Option<String>,
    },
    /// A change of every occurrence of a series known by its server instances only, sent to
    /// the series by `handle`.
    Series { handle: String, change: Change },
}

fn gone() -> Error {
    Error::NotFound("This event is no longer available.".into())
}

fn damaged() -> Error {
    Error::Storage("A stored event of this series is damaged.".into())
}

/// The object `uid` of the local calendar `calendar`, from its item rows in `copy`.
pub fn object(
    store: &dyn Store,
    calendar: i64,
    uid: &str,
    copy: ObjectCopy,
) -> Result<CalendarObject> {
    let (info, items) = store
        .calendar_object(calendar, uid, copy)?
        .ok_or_else(gone)?;
    build(info, items)
}

/// The object a create makes: a single event, or a series with the composer's rule (an RRULE
/// built in `hyperbox-ical`), keyed by the client id. A timed series repeats in its zone. Its
/// iCalendar text is for a backend that writes text (CalDAV): an event with guests names the
/// account as its organizer there (RFC 5545 3.8.4.1).
pub(crate) fn created(key: &ItemKey, new: &NewEvent, account: &str) -> Result<CalendarObject> {
    let when = new.when.clone();
    let kind = match &new.repeat {
        Some(rule) => ItemKind::Master {
            recurrence: Recurrence::Rule {
                rrule: vec![ical::repeat::rule(&rule.draft, &when)?],
                rdate: Vec::new(),
                exdate: Vec::new(),
            },
        },
        None => ItemKind::Single,
    };
    let guests = (new.guests.iter())
        .map(|email| Guest {
            email: email.clone(),
            name: email.clone(),
            status: GuestStatus::Unanswered,
            is_self: false,
        })
        .collect();
    let master = CalendarItem {
        key: ItemKey {
            uid: key.uid.clone(),
            recurrence_id: None,
        },
        kind,
        instance: Some(key.uid.clone()),
        event: Event {
            title: new.title.clone(),
            when,
            details: Details {
                occurrence: Occurrence::Single,
                role: Role::Organizer,
                conference: new.add_meet.then(pending_meet),
                guests,
                ..Details::default()
            },
        },
    };
    let mut object = CalendarObject {
        uid: key.uid.clone(),
        revision: None,
        handle: String::new(),
        raw: None,
        master: Some(master),
        overrides: Vec::new(),
    };
    let mut ics = to_ical(&object)?;
    if let Some(e) = ics.master.as_mut()
        && !e.attendees.is_empty()
        && e.organizer.is_none()
    {
        e.organizer = Some(ical::Person::new(account.trim(), account.trim()));
    }
    object.raw = Some(ics.to_ics().ok_or_else(unwritable)?);
    Ok(object)
}

/// The object's rows as its iCalendar text over `base` (the text of the provider's copy it
/// replaces), for a backend that writes text (CalDAV): the rows' values win, and every line
/// that only the provider's copy holds stays. The rows decide who is invited, but not what a
/// guest answered: a guest's ATTENDEE line is the provider's, where the server put the guest's
/// reply after the person's edit. The account's own answer is the rows' only on the items
/// `answered` (by RECURRENCE-ID), whose answer the person gave in Hyperbox (the engine's mark).
/// Else it is the provider's too, so an answer given on another device stays.
pub(crate) fn over(
    object: &mut CalendarObject,
    base: Option<String>,
    answered: &HashSet<Option<String>>,
) -> Result<()> {
    object.raw = base;
    let theirs = parsed(object);
    let mut ics = to_ical(object)?;
    if let Some(theirs) = theirs {
        let items = object.master.iter().chain(&object.overrides);
        for e in ics.master.iter_mut().chain(ics.overrides.iter_mut()) {
            let there = (theirs.master.iter().chain(&theirs.overrides))
                .find(|t| t.recurrence_id == e.recurrence_id)
                .or(theirs.master.as_ref());
            let own = (items.clone())
                .find(|i| i.key.recurrence_id == e.recurrence_id)
                .filter(|_| answered.contains(&e.recurrence_id));
            let answered_here = |email: &str| {
                own.is_some_and(|i| {
                    (i.event.details.guests.iter())
                        .any(|g| g.is_self && g.email.eq_ignore_ascii_case(email))
                })
            };
            for attendee in (e.attendees.iter_mut()).filter(|a| !answered_here(&a.person.email)) {
                let reply = there.and_then(|t| {
                    (t.attendees.iter())
                        .find(|r| r.person.email.eq_ignore_ascii_case(&attendee.person.email))
                });
                if let Some(reply) = reply {
                    attendee.clone_from(reply);
                }
            }
        }
    }
    object.raw = Some(ics.to_ics().ok_or_else(unwritable)?);
    Ok(())
}

/// The items of the person's copy `local` whose own answer differs from the provider's copy
/// after the changes sent so far (`sent`, `ObjectCopy::Sent`): the answers that queued changes
/// gave in Hyperbox. An occurrence without its own item in `sent` has the master's answer.
pub(crate) fn answered(local: &[CalendarItem], sent: &[CalendarItem]) -> Vec<Option<String>> {
    let own = |i: &CalendarItem| {
        let me = (i.event.details.guests.iter()).find(|g| g.is_self);
        (i.event.details.response, me.map(|g| g.status))
    };
    let master = sent.iter().find(|i| i.key.recurrence_id.is_none());
    (local.iter())
        .filter(|l| {
            let before = (sent.iter()).find(|s| s.key == l.key).or(master).map(own);
            before.is_some_and(|b| b != own(l))
        })
        .map(|l| l.key.recurrence_id.clone())
        .collect()
}

/// An event that the account's edit gave its first guests names the account as its
/// ORGANIZER, as a create does (RFC 5545 3.8.4.1): servers that schedule and guests'
/// calendars need it. Called only when the stored object had no guest: an event that has
/// guests and no organizer (an import, another app's event) never gets one from an edit, so
/// its guests get no invitation from this account.
fn organize(object: &mut ical::Object, account: &str) {
    let account = account.trim();
    if account.is_empty() {
        return;
    }
    for e in object.master.iter_mut().chain(object.overrides.iter_mut()) {
        if !e.attendees.is_empty() && e.organizer.is_none() {
            e.organizer = Some(ical::Person::new(account, ""));
        }
    }
}

/// The REQUEST of a new event to its guests (iMIP): the whole object. None without guests.
pub(crate) fn invitation(object: &CalendarObject) -> Vec<Target> {
    let Some(made) = parsed(object) else {
        return Vec::new();
    };
    let invited = (made.master.iter().chain(&made.overrides)).any(|e| !e.attendees.is_empty());
    match invited {
        true => vec![Target {
            method: ical::itip::Method::Request,
            object: made,
        }],
        false => Vec::new(),
    }
}

fn unwritable() -> Error {
    Error::Invalid("This event holds a time or a rule that cannot be written.".into())
}

/// A Meet room the provider makes when it saves the event.
fn pending_meet() -> ConferenceState {
    ConferenceState {
        kind: ConferenceKind::Meet,
        state: RoomState::Pending,
    }
}

/// Asks for a Meet room on the item `occurrence` of `object` (the master or single event for
/// `None`) when it has no room.
pub(crate) fn ask_meet(object: &mut CalendarObject, occurrence: Option<&str>) {
    let item = match occurrence {
        None => object.master.as_mut(),
        Some(rid) => {
            (object.overrides.iter_mut()).find(|o| o.key.recurrence_id.as_deref() == Some(rid))
        }
    };
    if let Some(item) = item.filter(|i| i.event.details.conference.is_none()) {
        item.event.details.conference = Some(pending_meet());
    }
}

/// The object of `info` with its items: the master (or the single event, or an occurrence
/// that the provider keyed by its own id) and its overrides by RECURRENCE-ID.
pub fn build(info: ObjectInfo, items: Vec<CalendarItem>) -> Result<CalendarObject> {
    let mut master = None;
    let mut exceptions = Vec::new();
    let mut instances = Vec::new();
    for item in items {
        let whole = item.key.recurrence_id.is_none();
        match item.kind {
            ItemKind::Master { .. } | ItemKind::Single if !whole => return Err(damaged()),
            _ if whole => {
                if master.replace(item).is_some() {
                    return Err(damaged());
                }
            }
            ItemKind::Exception => exceptions.push(item),
            _ => instances.push(item),
        }
    }
    if master.is_none() {
        exceptions.append(&mut instances);
    }
    if master.is_none() && exceptions.is_empty() {
        return Err(gone());
    }
    exceptions.sort_by(|a, b| a.key.recurrence_id.cmp(&b.key.recurrence_id));
    Ok(CalendarObject {
        uid: info.uid,
        revision: info.revision,
        handle: info.handle,
        raw: info.raw,
        master,
        overrides: exceptions,
    })
}

/// The writes of `action` on `object`. Errors as `scope::apply` gives them; `Rejected` for a
/// `Following` change of a series known by its server instances only.
pub fn edit(object: &CalendarObject, action: &Action) -> Result<Vec<Write>> {
    planned(object, action).map(|(writes, _)| writes)
}

/// [`edit`] with the iTIP messages of the action (`scope::Outcome::targets`): what guests or
/// the organizer must hear when nobody else tells them (iMIP). None for a series known by
/// its server instances only.
pub(crate) fn planned(
    object: &CalendarObject,
    action: &Action,
) -> Result<(Vec<Write>, Vec<Target>)> {
    // A change of one occurrence (or of the following ones) that names the whole series would
    // go to every occurrence: never sent (a CalDAV exception queued by an older build).
    let series =
        (object.master.as_ref()).is_some_and(|m| matches!(m.kind, ItemKind::Master { .. }));
    if series
        && action.occurrence.is_none()
        && action.scope != Scope::All
        && !matches!(action.change, Change::Create(_))
    {
        return Err(Error::Rejected(
            "This change names the whole series instead of one occurrence. Open the event again and repeat the change.".into(),
        ));
    }
    let instances = object.master.is_none()
        && (object.overrides.iter()).any(|o| o.kind == ItemKind::ServerInstance);
    if instances && !matches!(action.change, Change::Create(_)) {
        match action.scope {
            Scope::Following => {
                return Err(Error::Rejected(
                    "Change the following occurrences of this series in the provider's own calendar app."
                        .into(),
                ));
            }
            Scope::All => {
                let write = match action.change {
                    Change::Delete | Change::Remove => delete(object),
                    _ => Write::Series {
                        handle: object.handle.clone(),
                        change: action.change.clone(),
                    },
                };
                return Ok((vec![write], Vec::new()));
            }
            Scope::This => {}
        }
    }
    let before = to_ical(object)?;
    let mut outcome = ical::scope::apply(&before, action)?;
    let had_guests =
        (before.master.iter().chain(&before.overrides)).any(|e| !e.attendees.is_empty());
    if object.raw.is_some() && matches!(action.change, Change::Edit(_)) && !had_guests {
        let edited = outcome.edits.iter_mut().filter_map(|edit| match edit {
            ObjectEdit::Put(o) | ObjectEdit::Create(o) => Some(o),
            ObjectEdit::Delete { .. } => None,
        });
        for o in edited.chain(outcome.targets.iter_mut().map(|t| &mut t.object)) {
            organize(o, &action.account);
        }
    }
    let mut writes = Vec::new();
    for edit in outcome.edits {
        writes.push(match edit {
            ObjectEdit::Put(edited) => Write::Put(back(object, &before, &edited, action, false)?),
            ObjectEdit::Create(made) => Write::Create(back(object, &before, &made, action, true)?),
            // The last known instance of a series goes, not the series.
            ObjectEdit::Delete { .. } if instances => Write::Put(CalendarObject {
                overrides: Vec::new(),
                ..object.clone()
            }),
            ObjectEdit::Delete { .. } => delete(object),
        });
    }
    Ok((writes, outcome.targets))
}

fn delete(object: &CalendarObject) -> Write {
    Write::Delete {
        uid: object.uid.clone(),
        handle: object.handle.clone(),
        revision: object.revision.clone(),
    }
}

/// The object's stored text, parsed. Floating times read as CalDAV read them: in the zone
/// that the rows got for them.
pub(crate) fn parsed(object: &CalendarObject) -> Option<ical::Object> {
    let first = object.master.iter().chain(&object.overrides).next()?;
    let floating = match &first.event.when {
        When::Timed { timezone, .. } if !timezone.is_empty() => timezone.as_str(),
        _ => "UTC",
    };
    let parsed = ical::parse(object.raw.as_deref()?.as_bytes(), floating).ok()?;
    parsed.objects.into_iter().find(|o| o.uid == object.uid)
}

/// The object as iCalendar text, for a file: with every line the provider's copy has. `None` for
/// one that only its server instances tell of, which has no rules to write.
pub fn to_ics(object: &CalendarObject) -> Result<Option<String>> {
    let instances = (object.master.iter().chain(&object.overrides))
        .any(|i| matches!(i.kind, ItemKind::ServerInstance));
    if instances || (object.master.is_none() && object.overrides.is_empty()) {
        return Ok(None);
    }
    Ok(to_ical(object)?.to_ics())
}

/// A new object from the iCalendar text of a file, for the calendar of `account`, under the
/// identity `uid`. It has no video room: a room belongs to the event it was made for. `None`
/// when the text holds no whole event.
pub fn from_ics(text: &str, uid: &str, account: &str) -> Option<CalendarObject> {
    let mut parsed = ical::parse(text.as_bytes(), "UTC").ok()?;
    let mut ics = (parsed.objects.len() == 1).then(|| parsed.objects.remove(0))?;
    ics.uid = uid.to_owned();
    for e in ics.master.iter_mut().chain(&mut ics.overrides) {
        e.uid = uid.to_owned();
    }
    let master = row(ics.master.as_ref()?, None, None, None, account);
    let overrides = (ics.overrides.iter())
        .map(|e| row(e, None, Some(&master), None, account))
        .collect();
    Some(CalendarObject {
        uid: uid.to_owned(),
        revision: None,
        handle: String::new(),
        raw: Some(ics.to_ics()?),
        master: Some(master),
        overrides,
    })
}

/// The object as `hyperbox-ical` edits it: the stored text when there is one, so that every
/// line the rows do not hold is kept, with the rows' values over it.
fn to_ical(object: &CalendarObject) -> Result<ical::Object> {
    let items = object.master.iter().chain(&object.overrides);
    let first = items.clone().next().ok_or_else(gone)?;
    let mut ics = parsed(object).unwrap_or_else(|| {
        let mut fresh = ical::Object::new(ical::Event::new(&object.uid, first.event.when.clone()));
        fresh.master = None;
        fresh
    });
    let mut stored: Vec<ical::Event> = ics.master.take().into_iter().collect();
    stored.append(&mut ics.overrides);
    let mut take = |rid: &Option<String>| {
        let at = stored.iter().position(|e| e.recurrence_id == *rid)?;
        Some(stored.remove(at))
    };
    ics.master = (object.master.as_ref()).map(|item| overlay(take(&None), item, &object.uid));
    ics.overrides = (object.overrides.iter())
        .map(|item| overlay(take(&item.key.recurrence_id), item, &object.uid))
        .collect();
    ics.uid = object.uid.clone();
    Ok(ics)
}

/// The row's values on the stored event (a new one when there is none). A value equal to the
/// stored one keeps its line.
fn overlay(stored: Option<ical::Event>, item: &CalendarItem, uid: &str) -> ical::Event {
    let event = &item.event;
    let mut e = stored.unwrap_or_else(|| ical::Event::new(uid, event.when.clone()));
    e.uid = uid.to_owned();
    e.recurrence_id = item.key.recurrence_id.clone();
    e.title = event.title.clone();
    e.when = event.when.clone();
    e.recurrence = match &item.kind {
        ItemKind::Master {
            recurrence:
                Recurrence::Rule {
                    rrule,
                    rdate,
                    exdate,
                },
        } => Some(ical::Recurrence {
            rrule: rrule.clone(),
            rdate: rdate.clone(),
            exdate: exdate.clone(),
        }),
        _ => None,
    };
    e.location = event.details.location.clone();
    e.notes = event.details.notes.clone();
    e.url = event.details.web_url.clone();
    if event.details.cancelled {
        e.status = ical::Status::Cancelled;
    } else if e.status == ical::Status::Cancelled {
        e.status = ical::Status::Confirmed;
    }
    if !same_guests(&guests(&e), &event.details.guests) {
        set_guests(&mut e, &event.details.guests);
    }
    e
}

/// The event's guests as the rows hold them: the organizer first, then the attendees.
fn guests(e: &ical::Event) -> Vec<Guest> {
    let organizer = e.organizer.as_ref();
    let is_organizer = |email: &str| organizer.is_some_and(|o| o.email.eq_ignore_ascii_case(email));
    let first = organizer.map(|o| Guest {
        email: o.email.clone(),
        name: o.name.clone(),
        status: GuestStatus::Organizer,
        is_self: false,
    });
    let attendees = (e.attendees.iter())
        .filter(|a| !is_organizer(&a.person.email))
        .map(|a| Guest {
            email: a.person.email.clone(),
            name: a.person.name.clone(),
            status: guest_status(a.status),
            is_self: false,
        });
    first.into_iter().chain(attendees).collect()
}

/// The same people with the same answers, in any order and case.
fn same_guests(a: &[Guest], b: &[Guest]) -> bool {
    let key = |guests: &[Guest]| {
        let mut keys: Vec<_> = (guests.iter())
            .map(|g| (g.email.trim().to_lowercase(), g.status))
            .collect();
        keys.sort_by(|x, y| x.0.cmp(&y.0).then((x.1 as u8).cmp(&(y.1 as u8))));
        keys.dedup();
        keys
    };
    key(a) == key(b)
}

/// The rows' guest list on the event. A person already there keeps their parameters.
fn set_guests(e: &mut ical::Event, list: &[Guest]) {
    let organizer = list.iter().find(|g| g.status == GuestStatus::Organizer);
    e.organizer = organizer.map(|g| match e.organizer.take() {
        Some(person) if person.email.eq_ignore_ascii_case(&g.email) => person,
        _ => ical::Person::new(g.email.clone(), g.name.clone()),
    });
    let is_organizer = |email: &str| organizer.is_some_and(|o| o.email.eq_ignore_ascii_case(email));
    let mut old = std::mem::take(&mut e.attendees);
    // The organizer's own ATTENDEE line is not in the list.
    e.attendees = old
        .extract_if(.., |a| is_organizer(&a.person.email))
        .collect();
    for guest in list.iter().filter(|g| g.status != GuestStatus::Organizer) {
        let known = old
            .iter()
            .position(|a| a.person.email.eq_ignore_ascii_case(&guest.email));
        let attendee = match known {
            Some(at) => {
                let mut attendee = old.remove(at);
                if guest_status(attendee.status) != guest.status {
                    attendee.status = part_stat(guest.status);
                }
                attendee
            }
            None => ical::Attendee::new(
                ical::Person::new(guest.email.clone(), guest.name.clone()),
                part_stat(guest.status),
            ),
        };
        e.attendees.push(attendee);
    }
}

fn guest_status(status: ical::PartStat) -> GuestStatus {
    match status {
        ical::PartStat::Accepted => GuestStatus::Yes,
        ical::PartStat::Tentative => GuestStatus::Maybe,
        ical::PartStat::Declined => GuestStatus::No,
        ical::PartStat::NeedsAction | ical::PartStat::Delegated => GuestStatus::Unanswered,
    }
}

fn part_stat(status: GuestStatus) -> ical::PartStat {
    match status {
        GuestStatus::Yes | GuestStatus::Organizer => ical::PartStat::Accepted,
        GuestStatus::Maybe => ical::PartStat::Tentative,
        GuestStatus::No => ical::PartStat::Declined,
        GuestStatus::Unanswered => ical::PartStat::NeedsAction,
    }
}

/// The object that `hyperbox-ical` wrote, as rows. `new`: the object a split starts, which
/// has no provider identity yet.
fn back(
    source: &CalendarObject,
    before: &ical::Object,
    edited: &ical::Object,
    action: &Action,
    new: bool,
) -> Result<CalendarObject> {
    let master = source.master.as_ref();
    // A move of the series gives every override a new RECURRENCE-ID, in the same order.
    let when = |o: &ical::Object| o.master.as_ref().map(|m| m.when.clone());
    let moved =
        !new && when(edited) != when(before) && edited.overrides.len() == source.overrides.len();
    let own = |rid: &Option<String>, at: usize| match moved {
        true => source.overrides.get(at),
        false => source
            .overrides
            .iter()
            .find(|o| o.key.recurrence_id == *rid),
    };
    let item = |e: &ical::Event, base: Option<&CalendarItem>, shown: Option<&ical::Event>| {
        let mut item = row(e, base, master, shown, &action.account);
        if new {
            item.instance = None;
            item.event.details.etag.clear();
            item.event.details.web_url.clear();
            if item.key.recurrence_id.is_some() {
                item.event.details.series_id = edited.uid.clone();
            }
        }
        item
    };
    let shown = |rid: &Option<String>| {
        (before.master.iter().chain(&before.overrides)).find(|e| e.recurrence_id == *rid)
    };
    let raw = match &source.raw {
        Some(_) => Some(edited.to_ics().ok_or_else(unwritable)?),
        None => None,
    };
    Ok(CalendarObject {
        uid: edited.uid.clone(),
        revision: source.revision.clone().filter(|_| !new),
        handle: if new {
            String::new()
        } else {
            source.handle.clone()
        },
        raw,
        master: (edited.master.as_ref()).map(|e| item(e, master, shown(&None))),
        overrides: (edited.overrides.iter().enumerate())
            .map(|(at, e)| {
                let base = own(&e.recurrence_id, at);
                // An occurrence without a row of its own showed the master's guests.
                let key = base.and_then(|b| b.key.recurrence_id.clone());
                item(e, base, shown(&key))
            })
            .collect(),
    })
}

/// One edited event as a row: the values of `e` over its own row (`base`), or over the
/// master's for an occurrence that had no row. `shown` is the event before the action (the
/// master for an occurrence without a row): a guest list that the action did not change stays
/// the row's own list.
fn row(
    e: &ical::Event,
    base: Option<&CalendarItem>,
    master: Option<&CalendarItem>,
    shown: Option<&ical::Event>,
    account: &str,
) -> CalendarItem {
    let rid = e.recurrence_id.clone();
    let (mut details, kind, instance) = match (base, master) {
        (Some(base), _) => (
            base.event.details.clone(),
            base.kind.clone(),
            base.instance.clone(),
        ),
        (None, Some(master)) if rid.is_some() => {
            let mut details = master.event.details.clone();
            details.occurrence = Occurrence::Instance;
            details.series_id = (master.instance.clone()).unwrap_or_else(|| e.uid.clone());
            details.original_start_ms = rid.as_deref().and_then(rid_ms);
            (details, ItemKind::Exception, None)
        }
        (None, _) => (Default::default(), ItemKind::Single, None),
    };
    let kind = match (&e.recurrence, rid.is_some(), kind) {
        (Some(rules), _, _) => ItemKind::Master {
            recurrence: Recurrence::Rule {
                rrule: rules.rrule.clone(),
                rdate: rules.rdate.clone(),
                exdate: rules.exdate.clone(),
            },
        },
        (None, _, ItemKind::ServerInstance) => ItemKind::ServerInstance,
        (None, true, _) => ItemKind::Exception,
        (None, false, _) => ItemKind::Single,
    };
    let list = guests(e);
    if !shown.is_some_and(|s| same_guests(&guests(s), &list)) {
        let own = &details.guests;
        details.guests = (list.into_iter())
            .map(|mut guest| {
                let known = own
                    .iter()
                    .find(|g| g.email.eq_ignore_ascii_case(&guest.email));
                guest.is_self = known.map_or_else(
                    || guest.email.eq_ignore_ascii_case(account.trim()),
                    |g| g.is_self,
                );
                if let Some(known) = known {
                    guest.name = known.name.clone();
                }
                guest
            })
            .collect();
    }
    if details.response.is_some() {
        let me = details.guests.iter().find(|g| g.is_self);
        if let Some(answer) = me.and_then(|g| rsvp(g.status)) {
            details.response = Some(answer);
        }
    }
    details.location = e.location.clone();
    details.notes = e.notes.clone();
    details.web_url = e.url.clone();
    details.cancelled = e.status == ical::Status::Cancelled;
    CalendarItem {
        key: ItemKey {
            uid: e.uid.clone(),
            recurrence_id: rid,
        },
        kind,
        instance,
        event: Event {
            title: e.title.clone(),
            when: e.when.clone(),
            details,
        },
    }
}

fn rsvp(status: GuestStatus) -> Option<Rsvp> {
    match status {
        GuestStatus::Yes => Some(Rsvp::Yes),
        GuestStatus::Maybe => Some(Rsvp::Maybe),
        GuestStatus::No => Some(Rsvp::No),
        GuestStatus::Unanswered => Some(Rsvp::Unanswered),
        GuestStatus::Organizer => None,
    }
}

/// Whether the provider's copy of a series still has an occurrence from the occurrence `rid`
/// on: the old series of a split that this split did not end there. `false` when the copy
/// cannot tell, so that the new series of a split stays (two series show the occurrences
/// twice; no series loses them).
pub(crate) fn runs_from(copy: &CalendarObject, rid: &str) -> bool {
    const YEARS: i64 = 10 * 366 * 86_400_000;
    let (Some(from), Ok(ics)) = (rid_ms(rid), to_ical(copy)) else {
        return false;
    };
    let Some(master) = &ics.master else {
        return false;
    };
    let date = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms)
            .map(|t| t.to_zoned(jiff::tz::TimeZone::UTC).date().to_string())
            .unwrap_or_default()
    };
    let range = CalendarRange {
        start_ms: from,
        end_ms: from + YEARS,
        start_date: date(from),
        end_date: date(from + YEARS),
    };
    let expansion = ical::expand(master, &ics.overrides, &range);
    (expansion.occurrences.iter()).any(|o| rid_ms(&o.recurrence_id).is_some_and(|at| at >= from))
}

/// A RECURRENCE-ID key (`YYYYMMDD` or `YYYYMMDDTHHMMSSZ`) in milliseconds, UTC midnight for a
/// date.
fn rid_ms(rid: &str) -> Option<i64> {
    let at = match rid.len() {
        8 => jiff::civil::Date::strptime("%Y%m%d", rid)
            .ok()?
            .at(0, 0, 0, 0),
        16 => jiff::civil::DateTime::strptime("%Y%m%dT%H%M%SZ", rid).ok()?,
        _ => return None,
    };
    let at = at.to_zoned(jiff::tz::TimeZone::UTC).ok()?;
    Some(at.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyperbox_core::contract::calendar::EventEdit;

    const ME: &str = "lina@example.com";

    #[test]
    fn an_object_goes_to_a_file_and_comes_back_with_its_series_and_lines() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//T//EN\r\nBEGIN:VEVENT\r\nUID:old@example.com\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T100000Z\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\nSUMMARY:Standup\r\nX-KEEP:yes\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:old@example.com\r\nDTSTAMP:20261201T000000Z\r\nRECURRENCE-ID:20261208T090000Z\r\nDTSTART:20261208T110000Z\r\nDTEND:20261208T120000Z\r\nSUMMARY:Standup, later\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let made = from_ics(text, "new", "me@example.com").unwrap();
        assert_eq!((made.uid.as_str(), made.overrides.len()), ("new", 1));
        let master = made.master.as_ref().unwrap();
        assert!(matches!(master.kind, ItemKind::Master { .. }));
        assert_eq!(made.overrides[0].event.title, "Standup, later");
        let out = to_ics(&made).unwrap().unwrap();
        for line in [
            "UID:new",
            "X-KEEP:yes",
            "RRULE:FREQ=WEEKLY;COUNT=4",
            "RECURRENCE-ID",
        ] {
            assert!(out.contains(line), "{line} in {out}");
        }
        assert!(!out.contains("old@example.com"));
        for bad in ["", "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n", "\u{0}"] {
            assert!(from_ics(bad, "new", "me@example.com").is_none());
        }
    }

    #[test]
    fn a_new_all_day_event_is_written_with_dates_only() {
        let key = ItemKey {
            uid: "day".into(),
            recurrence_id: None,
        };
        let when = When::AllDay {
            start: "2026-12-24".into(),
            end: "2026-12-26".into(),
        };
        let new = NewEvent {
            id: "day".into(),
            title: "Holiday".into(),
            when: when.clone(),
            guests: Vec::new(),
            add_meet: false,
            repeat: Some(hyperbox_core::contract::calendar::RepeatRule {
                draft: r#"{"frequency":"YEARLY","interval":1}"#.into(),
                timezone: "UTC".into(),
            }),
        };
        let object = created(&key, &new, ME).unwrap();
        let master = object.master.as_ref().unwrap();
        assert_eq!(master.event.when, when);
        assert!(matches!(master.kind, ItemKind::Master { .. }));
        let ics = object.raw.unwrap();
        assert!(ics.contains("DTSTART;VALUE=DATE:20261224"), "{ics}");
        assert!(ics.contains("DTEND;VALUE=DATE:20261226"), "{ics}");
        assert!(ics.contains("RRULE:FREQ=YEARLY"), "{ics}");
    }

    fn text(me: &str, dalia: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//EN\r\nBEGIN:VEVENT\r\n\
             UID:inv\r\nDTSTAMP:20261101T080000Z\r\nDTSTART:20261202T090000Z\r\n\
             DTEND:20261202T100000Z\r\nSUMMARY:Review\r\n\
             ORGANIZER:mailto:boss@example.com\r\n\
             ATTENDEE;PARTSTAT={me}:mailto:{ME}\r\n\
             ATTENDEE;PARTSTAT={dalia}:mailto:dalia@example.com\r\nEND:VEVENT\r\n\
             END:VCALENDAR\r\n"
        )
    }

    /// The person's copy of an invitation: the rows over the text Hyperbox last read.
    fn mine(read: &str, own: GuestStatus) -> CalendarObject {
        let guest = |email: &str, status, is_self| Guest {
            email: email.into(),
            name: email.into(),
            status,
            is_self,
        };
        let master = CalendarItem {
            key: ItemKey {
                uid: "inv".into(),
                recurrence_id: None,
            },
            kind: ItemKind::Single,
            instance: None,
            event: Event {
                title: "Review".into(),
                when: When::Timed {
                    start: 1_796_202_000_000,
                    end: 1_796_205_600_000,
                    timezone: "UTC".into(),
                },
                details: Details {
                    role: Role::Guest,
                    guests: vec![
                        guest("boss@example.com", GuestStatus::Organizer, false),
                        guest(ME, own, true),
                        guest("dalia@example.com", GuestStatus::Unanswered, false),
                    ],
                    ..Details::default()
                },
            },
        };
        CalendarObject {
            uid: "inv".into(),
            revision: Some("\"1\"".into()),
            handle: "/cal/inv.ics".into(),
            raw: Some(read.to_owned()),
            master: Some(master),
            overrides: Vec::new(),
        }
    }

    fn partstat(object: &CalendarObject, email: &str) -> ical::PartStat {
        let parsed = ical::parse(object.raw.as_deref().unwrap().as_bytes(), "UTC").unwrap();
        let master = parsed.objects[0].master.clone().unwrap();
        (master.attendees.iter())
            .find(|a| a.person.email.eq_ignore_ascii_case(email))
            .unwrap()
            .status
    }

    fn here(rids: &[Option<&str>]) -> HashSet<Option<String>> {
        rids.iter().map(|r| r.map(String::from)).collect()
    }

    /// "Keep mine" over the provider's copy: the account's own answer is the
    /// person's only on an item the engine marked as answered here; an answer given on
    /// another device stays. A guest's answer is always the provider's.
    #[test]
    fn keep_mine_takes_the_own_answer_from_here_only_when_it_was_given_here() {
        let read = text("NEEDS-ACTION", "NEEDS-ACTION");
        let theirs = text("ACCEPTED", "TENTATIVE");
        // Answered on the phone: the rows still show the answer that Hyperbox read.
        let mut elsewhere = mine(&read, GuestStatus::Unanswered);
        over(&mut elsewhere, Some(theirs.clone()), &here(&[])).unwrap();
        assert_eq!(partstat(&elsewhere, ME), ical::PartStat::Accepted);
        assert_eq!(
            partstat(&elsewhere, "dalia@example.com"),
            ical::PartStat::Tentative
        );
        // Answered here.
        let mut answered = mine(&read, GuestStatus::No);
        over(&mut answered, Some(theirs), &here(&[None])).unwrap();
        assert_eq!(partstat(&answered, ME), ical::PartStat::Declined);
        assert_eq!(
            partstat(&answered, "dalia@example.com"),
            ical::PartStat::Tentative
        );
        // Gone there: the person's copy is made again over its own text, with its answer.
        let mut gone = mine(&read, GuestStatus::Yes);
        let base = gone.raw.clone();
        over(&mut gone, base, &here(&[None])).unwrap();
        assert_eq!(partstat(&gone, ME), ical::PartStat::Accepted);
    }

    /// A sync during the conflict replaced the stored text with the
    /// provider's text, which has the person's answer too; then the provider's copy changed
    /// again. The person answered here, so "Keep mine" writes the person's answer.
    #[test]
    fn keep_mine_keeps_the_answer_given_here_after_the_stored_text_changed() {
        let synced = text("DECLINED", "NEEDS-ACTION");
        let theirs = text("ACCEPTED", "TENTATIVE");
        let mut answered = mine(&synced, GuestStatus::No);
        over(&mut answered, Some(theirs), &here(&[None])).unwrap();
        assert_eq!(partstat(&answered, ME), ical::PartStat::Declined);
        assert_eq!(
            partstat(&answered, "dalia@example.com"),
            ical::PartStat::Tentative
        );
    }

    /// A sync during the conflict replaced the stored text with the
    /// provider's text, where the person accepted on the phone. The rows still have the old
    /// answer, which the person did not give here: "Keep mine" keeps the provider's PARTSTAT.
    #[test]
    fn keep_mine_keeps_the_providers_answer_when_the_person_did_not_answer_here() {
        let synced = text("ACCEPTED", "NEEDS-ACTION");
        let mut old = mine(&synced, GuestStatus::Unanswered);
        over(&mut old, Some(synced.clone()), &here(&[])).unwrap();
        assert_eq!(partstat(&old, ME), ical::PartStat::Accepted);
    }

    /// The answers that queued changes gave: an item whose own answer differs from the copy
    /// as sent, and an occurrence made here whose answer differs from the master's. An item
    /// with the same answer, and an occurrence with the master's answer, are not marked.
    #[test]
    fn the_answers_given_here_are_the_items_that_differ_from_the_sent_copy() {
        let read = text("NEEDS-ACTION", "NEEDS-ACTION");
        let item = |rid: Option<&str>, own| {
            let mut item = mine(&read, own).master.unwrap();
            item.key.recurrence_id = rid.map(String::from);
            item.event.details.response = rsvp(own);
            item
        };
        let sent = [
            item(None, GuestStatus::Unanswered),
            item(Some("20261209T090000Z"), GuestStatus::Unanswered),
        ];
        let local = [
            item(None, GuestStatus::No),
            item(Some("20261209T090000Z"), GuestStatus::Unanswered),
            item(Some("20261216T090000Z"), GuestStatus::Yes),
            item(Some("20261223T090000Z"), GuestStatus::Unanswered),
        ];
        assert_eq!(
            answered(&local, &sent),
            [None, Some("20261216T090000Z".into())]
        );
        assert_eq!(answered(&sent, &sent), []);
    }

    fn stored(events: &str) -> CalendarObject {
        let text = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//EN\r\n{events}END:VCALENDAR\r\n"
        );
        let parsed = ical::parse(text.as_bytes(), "UTC")
            .unwrap()
            .objects
            .remove(0);
        let master = (parsed.master.as_ref()).map(|e| row(e, None, None, None, ME));
        let overrides = (parsed.overrides.iter())
            .map(|e| row(e, None, master.as_ref(), None, ME))
            .collect();
        CalendarObject {
            uid: parsed.uid.clone(),
            revision: Some("\"1\"".into()),
            handle: "/cal/m.ics".into(),
            raw: Some(text),
            master,
            overrides,
        }
    }

    fn unchanged() -> EventEdit {
        EventEdit {
            title: None,
            when: None,
            guests: Vec::new(),
            removed_guests: Vec::new(),
            add_meet: false,
        }
    }

    fn edit_of(occurrence: Option<&str>, scope: Scope, edit: EventEdit) -> Action {
        Action {
            occurrence: occurrence.map(String::from),
            scope,
            change: Change::Edit(edit),
            request: "00000000-0000-4000-8000-0000000000e1".into(),
            account: ME.into(),
        }
    }

    /// A mail as (METHOD, recipients, RECURRENCE-IDs of the message).
    type Mail = (String, Vec<String>, Vec<String>);

    /// The writes and the mails of an action.
    fn sent(object: &CalendarObject, action: &Action) -> (Vec<Write>, Vec<Mail>) {
        let (writes, targets) = planned(object, action).unwrap();
        let mails = super::super::imip::mails(&targets, ME, 0)
            .into_iter()
            .map(|m| {
                let method = m
                    .ics
                    .lines()
                    .find_map(|l| l.strip_prefix("METHOD:"))
                    .unwrap()
                    .to_owned();
                let rids = (m.ics.lines())
                    .filter_map(|l| l.strip_prefix("RECURRENCE-ID:"))
                    .map(String::from)
                    .collect();
                (method, m.to.into_iter().map(|a| a.email).collect(), rids)
            })
            .collect();
        (writes, mails)
    }

    fn written(writes: &[Write]) -> String {
        match &writes[0] {
            Write::Put(o) => o.raw.clone().unwrap(),
            other => panic!("{other:?}"),
        }
    }

    const EVENT: &str = "BEGIN:VEVENT\r\nUID:m\r\nDTSTAMP:20261101T080000Z\r\n\
DTSTART:20261202T090000Z\r\nDTEND:20261202T100000Z\r\nSUMMARY:Review\r\n";

    /// An event with guests and no organizer (an import, another app's event): an edit never
    /// makes the account its organizer, and its guests get no invitation. An event without
    /// guests that the edit gives its first guests names the account (no CN) and invites them.
    #[test]
    fn only_an_edit_that_gives_the_first_guests_names_the_organizer() {
        let imported = stored(&format!(
            "{EVENT}ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:dalia@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:omar@example.com\r\nEND:VEVENT\r\n"
        ));
        let title = EventEdit {
            title: Some("Review 2".into()),
            ..unchanged()
        };
        let (writes, mails) = sent(&imported, &edit_of(None, Scope::All, title));
        assert!(
            !written(&writes).contains("ORGANIZER"),
            "{}",
            written(&writes)
        );
        assert_eq!(mails, []);

        let alone = stored(&format!("{EVENT}END:VEVENT\r\n"));
        let invite = EventEdit {
            guests: vec!["dalia@example.com".into()],
            ..unchanged()
        };
        let (writes, mails) = sent(&alone, &edit_of(None, Scope::All, invite));
        assert!(
            written(&writes).contains(&format!("ORGANIZER:mailto:{ME}")),
            "{}",
            written(&writes)
        );
        assert_eq!(
            mails,
            [("REQUEST".into(), vec!["dalia@example.com".into()], vec![])]
        );
    }

    const SERIES: &str = "BEGIN:VEVENT\r\nUID:m\r\nDTSTAMP:20261101T080000Z\r\n\
DTSTART:20261202T090000Z\r\nDTEND:20261202T100000Z\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\n\
SUMMARY:Review\r\nORGANIZER:mailto:lina@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:lina@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:dalia@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:omar@example.com\r\nEND:VEVENT\r\n";

    /// A guest the organizer removes gets a CANCEL: of the whole event, or of the one
    /// occurrence it was removed from. The guests who stay get the REQUEST.
    #[test]
    fn a_removed_guest_gets_a_cancel() {
        let series = stored(SERIES);
        let remove = EventEdit {
            removed_guests: vec!["omar@example.com".into()],
            ..unchanged()
        };
        let (_, mails) = sent(&series, &edit_of(None, Scope::All, remove.clone()));
        assert_eq!(
            mails,
            [
                ("REQUEST".into(), vec!["dalia@example.com".into()], vec![]),
                ("CANCEL".into(), vec!["omar@example.com".into()], vec![]),
            ]
        );
        let second = "20261209T090000Z";
        let (_, mails) = sent(&series, &edit_of(Some(second), Scope::This, remove));
        assert_eq!(
            mails,
            [
                (
                    "REQUEST".into(),
                    vec!["dalia@example.com".into()],
                    vec![second.into()]
                ),
                (
                    "CANCEL".into(),
                    vec!["omar@example.com".into()],
                    vec![second.into()]
                ),
            ]
        );
    }

    /// A delete of the whole event is a CANCEL to every guest: of the master and of each
    /// override, once each, never to the account.
    #[test]
    fn a_whole_cancel_goes_to_the_guests_of_every_occurrence() {
        let with_zed = format!(
            "{SERIES}BEGIN:VEVENT\r\nUID:m\r\nDTSTAMP:20261101T080000Z\r\n\
RECURRENCE-ID:20261216T090000Z\r\nDTSTART:20261216T100000Z\r\nDTEND:20261216T110000Z\r\n\
SUMMARY:Review\r\nORGANIZER:mailto:lina@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:lina@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:DALIA@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:zed@example.com\r\nEND:VEVENT\r\n"
        );
        let delete = Action {
            change: Change::Delete,
            ..edit_of(None, Scope::All, unchanged())
        };
        let (_, mails) = sent(&stored(&with_zed), &delete);
        assert_eq!(
            mails,
            [(
                "CANCEL".into(),
                vec![
                    "dalia@example.com".into(),
                    "omar@example.com".into(),
                    "zed@example.com".into()
                ],
                vec![]
            )]
        );
    }
}
