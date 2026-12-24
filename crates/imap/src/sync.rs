//! `MailSource::sync` for IMAP. A first sync and a later one run the same steps; the cursor
//! (module `cursor`) says what is known.
//!
//! 1. LIST. A mailbox that is gone loses its copies.
//! 2. Each mailbox is examined. A changed UIDVALIDITY is [`Error::CursorExpired`]. A mailbox
//!    whose HIGHESTMODSEQ, UIDNEXT and message count did not change is skipped. For the UIDs
//!    at or above `below` the source finds changed flags, gone UIDs and new UIDs:
//!    QRESYNC: `UID FETCH below:* (UID FLAGS) (CHANGEDSINCE m VANISHED)`;
//!    CONDSTORE: the same without VANISHED, and `UID SEARCH UID below:*` for gone and new UIDs;
//!    else: `UID FETCH below:* (UID FLAGS)` and a diff with the known UIDs and flags.
//!    Under `below`, a window of the newest waiting UIDs is read with INTERNALDATE and size.
//! 3. Gone copies: a gone alias changes its Message's Folders; a gone Message with an alias
//!    left becomes `Deleted` plus `New` for the alias, which then names the Message.
//! 4. The newest waiting messages across all mailboxes (by INTERNALDATE) are fetched: at most
//!    `limit` sets of headers, flags, sizes and dates.
//! 5. Copies of them that the source already knows are found by Message-ID (`UID SEARCH
//!    HEADER Message-ID`, checked against the fetched header). The copy seen first names the
//!    Message; the others are aliases, so one Message-ID is one Message.
//!
//! A NO from the server during a sync is [`Error::Server`]: the next sync tries again, and one
//! bad answer does not stop the Account.

pub(crate) mod search;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use hyperbox_core::contract::source::{Change, Changes, RemoteSummary, StoredMessages, SyncCursor};
use hyperbox_core::contract::{Error, Result};

use crate::cursor::{FolderState, Loc, State};
use crate::gmail;
use crate::session::{Budget, Command, Fetched, Mailbox, Session};
use crate::uidset::UidSet;
use hyperbox_mime::headers;

/// Message-IDs per UID SEARCH, to keep each command short.
const SEARCH_BATCH: usize = 25;
/// Without CONDSTORE, a mailbox whose STATUS did not change is still opened after this many
/// seconds: a server can answer STATUS from a stale cache, and a flag changed elsewhere
/// shows in no STATUS item.
const FULL_CHECK_SECS: u64 = 15 * 60;
/// `full`: a person asked to refresh, so no mailbox is skipped after STATUS (contract v14c).
pub(crate) async fn sync(
    session: &mut Session,
    since: Option<&SyncCursor>,
    limit: usize,
    window_days: Option<u32>,
    now: u64,
    full: bool,
) -> Result<Changes> {
    run_sync(session, since, limit, window_days, now, full)
        .await
        .map_err(|e| match e {
            Error::Rejected(message) => Error::Server {
                message,
                retry_after: None,
            },
            other => other,
        })
}

async fn run_sync(
    session: &mut Session,
    since: Option<&SyncCursor>,
    limit: usize,
    window_days: Option<u32>,
    now: u64,
    full: bool,
) -> Result<Changes> {
    let mut state = account_state(since)?;
    let boundaries = delivery_boundaries(&state);
    if state.window_days.is_some() && window_days != state.window_days {
        // A wider setting can add messages among known UID ranges. Revisit those
        // ranges and keep existing identities, flag baselines and pending aliases.
        for folder in &mut state.folders {
            folder.below = folder.uidnext.max(1);
        }
    }
    state.window_days = window_days;
    let since_date = window_days.map(|days| {
        let day = i64::try_from(now)
            .ok()
            .and_then(|secs| time::OffsetDateTime::from_unix_timestamp(secs).ok())
            .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
            .date()
            .saturating_sub(time::Duration::days(i64::from(days)));
        format!(
            "{}-{}-{}",
            day.day(),
            &day.month().to_string()[..3],
            day.year().max(1)
        )
    });
    let limit = limit.max(1);
    let mut run = Run::default();
    let listed: Vec<String> = session
        .list()
        .await?
        .into_iter()
        .map(|f| f.remote_id)
        .collect();

    let mut gone = Vec::new();
    for folder in state.folders.iter().filter(|f| !listed.contains(&f.path)) {
        gone.push(folder.id);
        let id = folder.id;
        run.vanished
            .extend(folder.known.keys().map(|&uid| Loc { folder: id, uid }));
    }

    // Each discovered folder has one durable window boundary. After fetching the
    // newest heads, drain one folder's window in discovery order, like Geary's
    // FullFolderSync queue. A restart therefore resumes without opening every
    // other pending folder. Once all windows finish, reconcile the full list.
    let active_folder = window_days.and_then(|_| {
        state
            .folders
            .iter()
            .find(|f| f.below > 1 && listed.contains(&f.path))
            .map(|f| f.id)
    });
    let mut deferred = false;
    let mut scans = Vec::with_capacity(listed.len());
    for path in &listed {
        let prior = state.by_path(path).map(|f| f.id);
        if active_folder.is_some() && active_folder != prior {
            deferred = true;
            continue;
        }
        if let Some(scan) = scan(
            session,
            &mut state,
            &mut run,
            path,
            limit,
            since_date.as_deref(),
            now,
            full,
        )
        .await?
        {
            if let Some(old) = prior.filter(|&id| id != scan.id) {
                gone.push(old);
            }
            scans.push(scan);
        } else if prior.is_some() {
            // Losing access to a known mailbox isn't evidence its messages are gone.
            return Err(mailbox_unavailable());
        }
    }

    let vanished = std::mem::take(&mut run.vanished);
    let promoted = resolve_gone(&mut state, &mut run, &vanished, true);
    for id in gone {
        state.remove_folder(id);
    }

    let picks = pick(&scans, limit.saturating_sub(promoted.len()));
    let picked_locs: Vec<Loc> = picks
        .iter()
        .map(|&(s, i)| Loc {
            folder: scans[s].id,
            uid: scans[s].candidates[i].uid,
        })
        .collect();
    save_promoted(session, &mut state, &mut run, promoted).await?;
    let (mut headers, unread) = fetch_headers(session, &state, &picked_locs).await?;

    run.record_arrivals(&state, &boundaries, &picked_locs);
    let picked: Vec<(Loc, Fetched)> = picked_locs
        .iter()
        .filter_map(|loc| headers.remove(loc).map(|f| (*loc, f)))
        .collect();
    join_copies(session, &mut state, &mut run, &listed, picked).await?;

    let mut more = deferred;
    for (s, scan) in scans.iter().enumerate() {
        // A mailbox the server would not open for the fetch keeps its marks.
        let taken = if unread.contains(&scan.id) {
            0
        } else {
            picks.iter().filter(|&&(p, _)| p == s).count()
        };
        more |= advance(&mut state, scan, taken);
    }

    let cursor = state.encode();
    if more && since == Some(&cursor) {
        return Err(Error::Server {
            message: "IMAP sync did not advance the mailbox checkpoint".into(),
            retry_after: None,
        });
    }
    Ok(Changes {
        changes: run.into_changes(session, &state).await?,
        cursor,
        more,
    })
}

fn account_state(cursor: Option<&SyncCursor>) -> Result<State> {
    match cursor {
        Some(cursor) => State::decode(cursor)
            .ok_or_else(|| Error::CursorExpired("this is not an IMAP account cursor".into())),
        None => Ok(State::default()),
    }
}

/// A foreground page remembers its exclusive upper UID separately from the account's
/// mailbox marks. Opening refreshes the head, and scrolling steps past cached copies.
pub(crate) async fn folder_page(
    session: &mut Session,
    path: &str,
    from: Option<&SyncCursor>,
    limit: usize,
    account: Option<&SyncCursor>,
    stored: &dyn StoredMessages,
) -> Result<(Changes, Option<SyncCursor>)> {
    let mut state = account_state(account)?;
    let boundaries = delivery_boundaries(&state);
    let mailbox = session.examine(path).await?;
    let mut run = Run::default();
    if let Some(folder) = state.by_path(path) {
        let id = folder.id;
        let replaced = folder.uidvalidity != mailbox.uidvalidity;
        if replaced && from.is_some() {
            return Err(Error::CursorExpired("the mailbox changed".into()));
        }
        // Reconcile cached copies on open. A count alone can hide a deletion followed
        // by an arrival. A changed generation invalidates every previous UID.
        if from.is_none() && !folder.known.is_empty() {
            let known: UidSet = folder.known.keys().copied().collect();
            let present: BTreeSet<_> = if replaced {
                BTreeSet::new()
            } else {
                session.uid_present(&known.to_string()).await?
            };
            let gone = known
                .iter()
                .filter(|uid| !present.contains(uid))
                .map(|uid| Loc { folder: id, uid })
                .collect();
            let promoted = resolve_gone(&mut state, &mut run, &gone, true);
            if !promoted.is_empty() {
                save_promoted(session, &mut state, &mut run, promoted).await?;
                // Even a surviving copy can vanish during promotion. Restore the selection.
                if session.examine(path).await?.uidvalidity != mailbox.uidvalidity {
                    return Err(Error::CursorExpired(
                        "the mailbox changed during refresh".into(),
                    ));
                }
            }
        }
        if replaced {
            state.remove_folder(id);
        }
    }
    let id = match state.by_path(path) {
        Some(folder) => folder.id,
        None => state.add_folder(
            path,
            mailbox.uidvalidity,
            mailbox.highest_modseq.unwrap_or(0),
            mailbox.uidnext,
        ),
    };
    let mut high = match from {
        Some(cursor) => {
            let (name, validity, high): (String, u32, u32) = serde_json::from_str(&cursor.0)
                .map_err(|_| Error::CursorExpired("invalid folder page".into()))?;
            if name != path || validity != mailbox.uidvalidity {
                return Err(Error::CursorExpired(
                    "the folder page belongs to another mailbox".into(),
                ));
            }
            high
        }
        None if mailbox.uidnext > 0 => mailbox.uidnext - 1,
        None => u32::MAX,
    };
    let limit = limit.clamp(1, 200);
    let mut span = (limit as u32 * 2).max(64);
    let mut next = Vec::new();
    while high > 0 && mailbox.exists > 0 && next.len() <= limit {
        let low = high.saturating_sub(span - 1).max(1);
        let mut found = session
            .uid_search(Command::search().raw(format!("UID {low}:{high}")))
            .await?;
        found.retain(|uid| {
            (low..=high).contains(uid)
                && (from.is_none()
                    || !state.is_known(Loc {
                        folder: id,
                        uid: *uid,
                    }))
        });
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.dedup();
        next.extend(found.into_iter().take(limit + 1 - next.len()));
        high = low - 1;
        span = span.saturating_mul(2);
    }
    let more = next.len() > limit;
    next.truncate(limit);
    let high = next.last().copied().unwrap_or(1).saturating_sub(1);
    let locs: Vec<_> = next
        .into_iter()
        .map(|uid| Loc { folder: id, uid })
        .collect();
    let (locs, mut changes) =
        refresh_cached_head(session, &mut state, &mut run, id, locs, stored).await?;
    if from.is_none() {
        run.record_arrivals(&state, &boundaries, &locs);
    }
    let (mut headers, unread) = fetch_headers(session, &state, &locs).await?;
    if !unread.is_empty() {
        return Err(mailbox_unavailable());
    }
    let mut picked = Vec::new();
    let mut refreshed = BTreeSet::new();
    for loc in locs {
        let Some(fetched) = headers.remove(&loc) else {
            continue;
        };
        if session.gmail() {
            // A previously unverified UID or Gmail identity must use the ID from full
            // metadata. Recheck the old account-wide ID before retiring its store row.
            let old = state
                .folder(id)
                .and_then(|folder| folder.gmail_ids.get(&loc.uid));
            if let Some(&old) = old
                && Some(old) != fetched.gmail_id
            {
                run.deleted.push(gmail::remote_id(old));
            }
            picked.push((loc, fetched));
        } else if state.is_known(loc) {
            if let Some(flags) = fetched.flags {
                state.set_flags(loc, flags);
            }
            let canonical = state.canonical(loc);
            if refreshed.insert(canonical) {
                run.new.push((canonical, fetched));
            }
        } else {
            picked.push((loc, fetched));
        }
    }
    let listed: Vec<_> = state
        .folders
        .iter()
        .map(|folder| folder.path.clone())
        .collect();
    join_copies(session, &mut state, &mut run, &listed, picked).await?;
    let cursor = SyncCursor(
        serde_json::to_string(&(path, mailbox.uidvalidity, high))
            .expect("a mailbox page is plain data"),
    );
    changes.extend(run.into_changes(session, &state).await?);
    Ok((
        Changes {
            changes,
            cursor,
            more,
        },
        Some(state.encode()),
    ))
}

/// The mailbox is selected at this generation. Reuse headers only when both the cursor and
/// the local store agree on identity. Flag and label changes still come from the server.
async fn refresh_cached_head(
    session: &mut Session,
    state: &mut State,
    run: &mut Run,
    folder: u32,
    mut locs: Vec<Loc>,
    stored: &dyn StoredMessages,
) -> Result<(Vec<Loc>, Vec<Change>)> {
    let gmail = session.gmail();
    let mut candidates = BTreeMap::new();
    for &loc in &locs {
        let canonical = state.canonical(loc);
        if state.is_known(loc) && state.is_known(canonical) {
            let remote = state.remote_id(canonical);
            if !gmail || crate::gmail::id(&remote).is_some() {
                candidates.insert(loc.uid, remote);
            }
        }
    }
    if candidates.is_empty() {
        return Ok((locs, Vec::new()));
    }
    let ids = candidates.values().cloned().collect::<Vec<_>>();
    let present = stored.existing(&ids).await?;
    candidates.retain(|_, id| present.contains(id));
    if candidates.is_empty() {
        return Ok((locs, Vec::new()));
    }
    let set: UidSet = candidates.keys().copied().collect();
    let fields = if gmail {
        "(UID FLAGS X-GM-MSGID X-GM-LABELS)"
    } else {
        "(UID FLAGS)"
    };
    let answer = session
        .uid_fetch(&set.to_string(), fields, None, Budget::Listing)
        .await?;
    let folders = if gmail {
        session.gmail_folders().await?.to_vec()
    } else {
        Vec::new()
    };
    let mut reused = BTreeSet::new();
    let mut changes = Vec::new();
    for fetched in answer.messages {
        let Some(id) = candidates.get(&fetched.uid) else {
            continue;
        };
        let Some(flags) = fetched.flags else { continue };
        let loc = Loc {
            folder,
            uid: fetched.uid,
        };
        if gmail {
            if fetched.gmail_id != crate::gmail::id(id) || fetched.gmail_labels.is_none() {
                continue;
            }
            let home = &state.folder(folder).expect("selected mailbox").path;
            changes.push(Change::Folders {
                remote_id: id.clone(),
                folders: gmail::memberships(&folders, home, &fetched)?,
            });
            changes.push(Change::Flags {
                remote_id: id.clone(),
                flags,
            });
        } else {
            // Generic flags belong to each copy. Only the canonical copy sets the displayed flags.
            let canonical = state.canonical(loc);
            run.moved.insert(canonical);
            if loc == canonical {
                run.flagged.insert(canonical);
            }
        }
        state.set_flags(loc, flags);
        reused.insert(loc);
    }
    locs.retain(|loc| !reused.contains(loc));
    Ok((locs, changes))
}

/// UIDNEXT from the previous checkpoint. A replaced mailbox has a new local folder ID,
/// so its existing messages cannot become arrivals when its UIDVALIDITY changes.
fn delivery_boundaries(state: &State) -> BTreeMap<u32, u32> {
    state
        .folders
        .iter()
        .filter(|f| f.uidnext > 0)
        .map(|f| (f.id, f.uidnext))
        .collect()
}

/// What one call found, before it becomes [`Change`]s.
#[derive(Default)]
struct Run {
    /// Copies that are gone from the server.
    vanished: BTreeSet<Loc>,
    arrivals: Vec<Loc>,
    /// Messages whose flags changed.
    flagged: BTreeSet<Loc>,
    /// Messages whose set of Folders changed.
    moved: BTreeSet<Loc>,
    deleted: Vec<String>,
    new: Vec<(Loc, Fetched)>,
}

impl Run {
    fn record_arrivals(&mut self, state: &State, boundaries: &BTreeMap<u32, u32>, locs: &[Loc]) {
        self.arrivals.extend(locs.iter().copied().filter(|loc| {
            boundaries
                .get(&loc.folder)
                .is_some_and(|next| loc.uid >= *next)
                && !state.is_known(*loc)
        }));
    }

    async fn into_changes(self, session: &mut Session, state: &State) -> Result<Vec<Change>> {
        let gmail_folders = if session.gmail() {
            session.gmail_folders().await?.to_vec()
        } else {
            Vec::new()
        };
        let new: HashSet<Loc> = self.new.iter().map(|(loc, _)| *loc).collect();
        let current =
            |loc: &Loc| state.is_known(*loc) && !state.is_alias(*loc) && !new.contains(loc);
        let mut changes = Vec::new();
        let arrivals: HashSet<_> = self
            .arrivals
            .iter()
            .filter(|loc| state.is_known(**loc))
            .map(|loc| state.remote_id(state.canonical(*loc)))
            .collect();
        let mut summarized = HashSet::new();
        let mut gone = BTreeSet::new();
        for remote_id in self.deleted {
            if let Some(id) = gmail::id(&remote_id) {
                gone.insert(id);
            } else {
                changes.push(Change::Deleted { remote_id });
            }
        }
        for (loc, fetched) in self.new {
            let remote_id = state.remote_id(loc);
            let folders = if session.gmail()
                && let Some(id) = fetched.gmail_id
            {
                gone.remove(&id);
                if !summarized.insert(id) {
                    continue;
                }
                gmail::memberships(
                    &gmail_folders,
                    &state.folder(loc.folder).expect("known location").path,
                    &fetched,
                )?
            } else {
                state.paths(loc)
            };
            changes.push(Change::Summary(RemoteSummary {
                arrived: arrivals.contains(&remote_id),
                remote_id,
                provider_thread: fetched
                    .gmail_thread
                    .filter(|_| session.gmail())
                    .map(|id| id.to_string()),
                folders,
                flags: state.flags(loc).unwrap_or_default(),
                received: fetched.internal_date,
                headers: fetched.header.unwrap_or_default(),
                snippet: String::new(),
                size: fetched.size.map_or(0, u64::from),
            }));
        }
        for loc in self.flagged.iter().filter(|l| current(l)) {
            changes.push(Change::Flags {
                remote_id: state.remote_id(*loc),
                flags: state.flags(*loc).unwrap_or_default(),
            });
        }
        for loc in self.moved.iter().filter(|l| current(l)) {
            changes.push(Change::Folders {
                remote_id: state.remote_id(*loc),
                folders: state.paths(*loc),
            });
        }
        // A vanished UID may only mean Gmail removed one label. Confirm the account-wide
        // message before removing its row (and its cached body) from the store.
        for id in gone {
            changes.extend(gmail::recheck(session, id).await?);
        }
        Ok(changes)
    }
}

/// One mailbox's part of the call.
struct Scan {
    id: u32,
    mailbox: Mailbox,
    /// Messages to report, UID descending: new ones at or above `below` first, then the
    /// waiting ones under it.
    candidates: Vec<Candidate>,
    /// How many candidates are new ones at or above `below`.
    above: usize,
    /// The lowest UID the window under `below` covered, when it was read.
    window_low: Option<u32>,
    /// The time of a full diff without CONDSTORE; `None` after a STATUS skip or with
    /// CONDSTORE.
    checked: Option<u64>,
}

struct Candidate {
    uid: u32,
    date: i64,
}

// One scan step of one folder: grouping these into a struct would only rename them.
#[allow(clippy::too_many_arguments)]
async fn scan(
    session: &mut Session,
    state: &mut State,
    run: &mut Run,
    path: &str,
    limit: usize,
    since_date: Option<&str>,
    now: u64,
    full: bool,
) -> Result<Option<Scan>> {
    // Without CONDSTORE (`DeltaKind::FullDiff`) only a full diff finds changes, so STATUS goes
    // first. The same UIDVALIDITY, UIDNEXT and MESSAGES as at the end of the last complete scan
    // mean that no message came or went: the mailbox is not opened. A stale STATUS or a flag
    // changed elsewhere waits at most `FULL_CHECK_SECS`, or until a person's refresh (`full`);
    // the open folder has its own refresh (`folder_page`). When STATUS cannot tell (the selected mailbox gets none, see
    // `Session::status`), the EXAMINE answer is checked the same way.
    let full_diff = !session.condstore();
    let mut check_examine = false;
    if full_diff
        && !full
        && let Some(f) = state.by_path(path)
        && f.below == 1
        && f.checked
            .and_then(|checked| now.checked_sub(checked))
            .is_some_and(|age| age < FULL_CHECK_SECS)
    {
        match session.status(path).await? {
            Some(status) => {
                if let Some(scan) = unchanged(f, status) {
                    return Ok(Some(scan));
                }
            }
            None => check_examine = true,
        }
    }
    let Some(mailbox) = examine(session, path).await? else {
        return Ok(None);
    };
    let id = match state.by_path(path) {
        // Windowed full syncs cannot sweep stale generations outside the date window.
        // Retire their known UIDs explicitly and scan the replacement as a new mailbox.
        Some(f) if f.uidvalidity != mailbox.uidvalidity && since_date.is_some() => {
            run.vanished
                .extend(f.known.keys().map(|&uid| Loc { folder: f.id, uid }));
            state.add_folder(
                path,
                mailbox.uidvalidity,
                mailbox.highest_modseq.unwrap_or(0),
                mailbox.uidnext,
            )
        }
        Some(f) if f.uidvalidity != mailbox.uidvalidity => {
            return Err(Error::CursorExpired(format!(
                "the UIDVALIDITY of {path} changed"
            )));
        }
        Some(f) => f.id,
        None => state.add_folder(
            path,
            mailbox.uidvalidity,
            mailbox.highest_modseq.unwrap_or(0),
            mailbox.uidnext,
        ),
    };
    let folder = state.folder(id).expect("added above");
    if check_examine && let Some(scan) = unchanged(folder, mailbox) {
        return Ok(Some(scan));
    }
    let below = folder.below;
    let modseq = folder.modseq;
    let loc = |uid| Loc { folder: id, uid };
    let checked = full_diff.then_some(now);
    let empty = |window_low| Scan {
        id,
        mailbox,
        candidates: Vec::new(),
        above: 0,
        window_low,
        checked,
    };

    // Nothing changed: with QRESYNC every change (an expunge too) raises HIGHESTMODSEQ;
    // with CONDSTORE alone, an expunge shows only in the message count.
    let same_modseq = modseq > 0 && mailbox.highest_modseq == Some(modseq);
    let same_count =
        mailbox.uidnext == folder.uidnext && mailbox.exists as usize == folder.known.len();
    if below == 1 && same_modseq && (session.qresync() || same_count) {
        return Ok(Some(empty(None)));
    }

    if mailbox.exists == 0 {
        run.vanished
            .extend(folder.known.keys().map(|&uid| loc(uid)));
        return Ok(Some(empty((below > 1).then_some(1))));
    }

    // At or above `below`: changed flags, gone UIDs and new UIDs.
    let known: Vec<u32> = folder.known.keys().copied().collect();
    let lower = if since_date.is_some() && below == 1 {
        folder.uidnext.max(1)
    } else {
        below
    };
    // A foreground page can know copies below the background frontier. Keep tracking
    // their flags and expunges without enumerating every ancient UID in the folder.
    let older_known: UidSet = folder.known.range(..lower).map(|(&uid, _)| uid).collect();
    let region = if older_known.is_empty() {
        format!("{lower}:*")
    } else {
        format!("{older_known},{lower}:*")
    };
    let (changed, present) = match mailbox.highest_modseq {
        // No UID can be at or above `below` (a mailbox seen for the first time).
        _ if known.is_empty() && mailbox.uidnext != 0 && mailbox.uidnext <= lower => {
            (Vec::new(), Some(BTreeSet::new()))
        }
        Some(_) if modseq > 0 && session.qresync() => {
            let modifiers = format!("(CHANGEDSINCE {modseq} VANISHED)");
            let answer = session
                .uid_fetch(&region, "(UID FLAGS)", Some(&modifiers), Budget::Listing)
                .await?;
            run.vanished
                .extend(answer.vanished.iter().map(|&uid| loc(uid)));
            // The line that could not be read can name a new message or gone ones.
            let present = match answer.incomplete {
                true => Some(session.uid_present(&region).await?),
                false => None,
            };
            (answer.messages, present)
        }
        Some(_) if modseq > 0 => {
            let modifiers = format!("(CHANGEDSINCE {modseq})");
            let answer = session
                .uid_fetch(&region, "(UID FLAGS)", Some(&modifiers), Budget::Listing)
                .await?;
            let present = session.uid_present(&region).await?;
            (answer.messages, Some(present))
        }
        _ => {
            let answer = session.uid_list(&region, "(UID FLAGS)").await?;
            let present = answer.messages.iter().map(|f| f.uid).collect();
            (answer.messages, Some(present))
        }
    };
    let mut new_above: BTreeSet<u32> = BTreeSet::new();
    if let Some(present) = &present {
        let gone = known.iter().filter(|uid| !present.contains(uid));
        run.vanished.extend(gone.map(|&uid| loc(uid)));
        new_above.extend(present.iter().filter(|uid| !state.is_known(loc(**uid))));
    }
    for fetched in &changed {
        let here = loc(fetched.uid);
        let Some(flags) = fetched.flags else {
            // The parser took the line without its flags: it still names a new message.
            if !state.is_known(here) {
                new_above.insert(fetched.uid);
            }
            continue;
        };
        match state.flags(here) {
            Some(old) if old != flags => {
                state.set_flags(here, flags);
                if !state.is_alias(here) {
                    run.flagged.insert(here);
                }
            }
            Some(_) => {}
            None => {
                new_above.insert(fetched.uid);
            }
        }
    }
    new_above.retain(|uid| *uid >= lower && !run.vanished.contains(&loc(*uid)));

    let mut candidates = dated(session, &new_above.iter().copied().collect()).await?;
    let above = candidates.len();

    // Under `below`: the newest waiting UIDs, at least `limit` of them when there are.
    let mut window_low = None;
    if below > 1
        && let Some(since_date) = since_date
    {
        let high = below - 1;
        let search = Command::search().raw(format!("UID 1:{high} SINCE {since_date}"));
        let mut waiting = session.uid_search(search).await?;
        waiting.retain(|&uid| uid <= high && !state.is_known(loc(uid)));
        waiting.sort_unstable_by(|a, b| b.cmp(a));
        waiting.dedup();
        window_low = Some(if waiting.len() > limit {
            waiting[limit - 1]
        } else {
            1
        });
        waiting.truncate(limit);
        candidates.extend(dated(session, &waiting.into_iter().collect()).await?);
    } else if below > 1 {
        let mut hi = below - 1;
        let mut span = u32::try_from(limit.saturating_mul(2))
            .unwrap_or(u32::MAX)
            .max(64);
        let mut waiting = Vec::new();
        loop {
            let lo = hi.saturating_sub(span - 1).max(1);
            let answer = session
                .uid_list(&format!("{lo}:{hi}"), "(UID INTERNALDATE RFC822.SIZE)")
                .await?;
            let present: HashSet<u32> = answer.messages.iter().map(|f| f.uid).collect();
            let folder = state.folder(id).expect("added above");
            // Copies under `below` are known only as aliases found by Message-ID.
            let gone = folder
                .known
                .range(lo..=hi)
                .filter(|(uid, _)| !present.contains(uid));
            run.vanished.extend(gone.map(|(&uid, _)| loc(uid)));
            waiting.extend(
                answer
                    .messages
                    .iter()
                    .filter(|f| !folder.known.contains_key(&f.uid))
                    .map(candidate),
            );
            window_low = Some(lo);
            if waiting.len() >= limit || lo == 1 {
                break;
            }
            hi = lo - 1;
            span = span.saturating_mul(2);
        }
        waiting.sort_by_key(|c| std::cmp::Reverse(c.uid));
        candidates.extend(waiting);
    }

    Ok(Some(Scan {
        id,
        mailbox,
        candidates,
        above,
        window_low,
        checked,
    }))
}

/// A skip without a diff when `now` (STATUS or EXAMINE) shows the same UIDVALIDITY, UIDNEXT
/// and MESSAGES as the end of the last complete scan, and no other HIGHESTMODSEQ.
fn unchanged(f: &FolderState, now: Mailbox) -> Option<Scan> {
    (f.exists == Some(now.exists)
        && now.uidvalidity == f.uidvalidity
        && now.uidnext == f.uidnext
        && now.highest_modseq.is_none_or(|m| m == f.modseq))
    .then(|| Scan {
        id: f.id,
        mailbox: Mailbox {
            highest_modseq: (f.modseq > 0).then_some(f.modseq),
            ..now
        },
        candidates: Vec::new(),
        above: 0,
        window_low: None,
        checked: None,
    })
}

fn candidate(f: &Fetched) -> Candidate {
    Candidate {
        uid: f.uid,
        date: f.internal_date.unwrap_or(0),
    }
}

/// EXAMINE, or `None` when the server refuses this mailbox (some list mailboxes of other
/// namespaces that cannot be opened). Such a mailbox keeps its state and is tried again. An
/// answer too large ends the sync: its connection gives no more answers.
async fn examine(session: &mut Session, path: &str) -> Result<Option<Mailbox>> {
    match session.examine(path).await {
        Ok(mailbox) => Ok(Some(mailbox)),
        Err(Error::Rejected(_)) if session.usable() => Ok(None),
        Err(e) => Err(e),
    }
}

/// The INTERNALDATE and size of new UIDs, UID descending. UIDs that are gone meanwhile are
/// dropped.
async fn dated(session: &mut Session, uids: &UidSet) -> Result<Vec<Candidate>> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let answer = session
        .uid_list(&uids.to_string(), "(UID INTERNALDATE RFC822.SIZE)")
        .await?;
    let mut candidates: Vec<Candidate> = answer.messages.iter().map(candidate).collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.uid));
    Ok(candidates)
}

/// Applies gone copies to the state. A gone alias changes its Message's Folders; a gone
/// Message is `Deleted` (when `report`) and its first alias that is left names it. Returns those
/// aliases, to report as `New`.
fn resolve_gone(state: &mut State, run: &mut Run, gone: &BTreeSet<Loc>, report: bool) -> Vec<Loc> {
    let mut promoted = Vec::new();
    for &loc in gone {
        if !state.is_known(loc) {
            continue;
        }
        if state.is_alias(loc) {
            run.moved.insert(state.canonical(loc));
            state.remove(loc);
            continue;
        }
        if report {
            run.deleted.push(state.remote_id(loc));
        }
        let survivor = state
            .aliases_of(loc)
            .into_iter()
            .find(|a| !gone.contains(a));
        state.remove(loc);
        if let Some(alias) = survivor {
            state.promote(loc, alias);
            promoted.push(alias);
        }
    }
    promoted
}

/// The newest candidates across mailboxes by INTERNALDATE, as (scan, candidate) pairs, at most
/// `count` messages. Each mailbox gives a prefix
/// of its list, so `below` can move down in order.
fn pick(scans: &[Scan], count: usize) -> Vec<(usize, usize)> {
    let mut heads = vec![0; scans.len()];
    let mut picks = Vec::new();
    while picks.len() < count {
        let next = scans
            .iter()
            .enumerate()
            .filter(|(s, scan)| heads[*s] < scan.candidates.len())
            .max_by(|(a, x), (b, y)| {
                let (dx, dy) = (x.candidates[heads[*a]].date, y.candidates[heads[*b]].date);
                // Equal dates: the earlier mailbox first.
                dx.cmp(&dy).then(b.cmp(a))
            })
            .map(|(s, _)| s);
        let Some(s) = next else { break };
        picks.push((s, heads[s]));
        heads[s] += 1;
    }
    picks
}

/// Fetches headers, flags, dates and sizes, grouped by mailbox. Also returns the mailboxes that the server
/// refused to open.
async fn fetch_headers(
    session: &mut Session,
    state: &State,
    wanted: &[Loc],
) -> Result<(BTreeMap<Loc, Fetched>, HashSet<u32>)> {
    let mut by_folder: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for loc in wanted {
        by_folder.entry(loc.folder).or_default().push(loc.uid);
    }
    let mut headers = BTreeMap::new();
    let mut unread = HashSet::new();
    for (id, uids) in by_folder {
        let Some(folder) = state.folder(id) else {
            continue;
        };
        let mailbox = examine(session, &folder.path).await?;
        if mailbox.is_some_and(|m| m.uidvalidity != folder.uidvalidity) {
            return Err(Error::CursorExpired(
                "the mailbox changed during fetch".into(),
            ));
        }
        if mailbox.is_none() {
            unread.insert(id);
            continue;
        }
        let set: UidSet = uids.into_iter().collect();
        for fetched in selected_headers(session, &set).await? {
            headers.insert(
                Loc {
                    folder: id,
                    uid: fetched.uid,
                },
                fetched,
            );
        }
    }
    Ok((headers, unread))
}

/// Headers from the current read-only selection. Never fetch a body or set Seen.
async fn selected_headers(session: &mut Session, set: &UidSet) -> Result<Vec<Fetched>> {
    let gmail = session.gmail();
    let items = if gmail {
        "(UID FLAGS INTERNALDATE RFC822.SIZE X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[HEADER])"
    } else {
        "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER])"
    };
    let answer = session.uid_list(&set.to_string(), items).await?;
    let mut headers = Vec::with_capacity(answer.messages.len());
    for message in answer.messages {
        let message = match message.header {
            None if answer.incomplete => item_by_item(session, message.uid, gmail).await?,
            _ => message,
        };
        if message.header.is_some() {
            headers.push(message);
        }
    }
    if gmail
        && headers
            .iter()
            .any(|m| m.gmail_id.is_none() || m.gmail_thread.is_none() || m.gmail_labels.is_none())
    {
        return Err(gmail::incomplete());
    }
    Ok(headers)
}

/// The metadata of a message whose line could not be read: only the item that the parser does
/// not take stays unknown.
async fn item_by_item(session: &mut Session, uid: u32, gmail: bool) -> Result<Fetched> {
    let mut message = Fetched {
        uid,
        ..Fetched::default()
    };
    let all = [
        "(UID BODY.PEEK[HEADER])",
        "(UID FLAGS)",
        "(UID INTERNALDATE)",
        "(UID RFC822.SIZE)",
        "(UID X-GM-MSGID X-GM-THRID X-GM-LABELS)",
    ];
    for items in &all[..if gmail { 5 } else { 4 }] {
        let answer = session
            .uid_fetch(&uid.to_string(), items, None, Budget::Listing)
            .await?;
        for part in answer.messages {
            message.header = message.header.or(part.header);
            message.flags = message.flags.or(part.flags);
            message.internal_date = message.internal_date.or(part.internal_date);
            message.size = message.size.or(part.size);
            message.gmail_id = message.gmail_id.or(part.gmail_id);
            message.gmail_thread = message.gmail_thread.or(part.gmail_thread);
            message.gmail_labels = message.gmail_labels.or(part.gmail_labels);
        }
    }
    Ok(message)
}

/// An expunged canonical copy can have several aliases. Try each surviving copy
/// in order and keep the old store state if the server cannot open one to verify it.
async fn save_promoted(
    session: &mut Session,
    state: &mut State,
    run: &mut Run,
    mut promoted: Vec<Loc>,
) -> Result<()> {
    while !promoted.is_empty() {
        let (mut headers, unread) = fetch_headers(session, state, &promoted).await?;
        if !unread.is_empty() {
            return Err(mailbox_unavailable());
        }
        let mut missing = BTreeSet::new();
        for loc in promoted {
            if let Some(fetched) = headers.remove(&loc) {
                if let Some(flags) = fetched.flags {
                    state.set_flags(loc, flags);
                }
                run.new.push((loc, fetched));
            } else {
                missing.insert(loc);
            }
        }
        promoted = resolve_gone(state, run, &missing, false);
    }
    Ok(())
}

fn mailbox_unavailable() -> Error {
    Error::Server {
        message: "the mailbox could not be opened for headers".into(),
        retry_after: None,
    }
}

/// Records the picked messages, joins copies with one Message-ID into one Message, and queues
/// the `New` changes.
async fn join_copies(
    session: &mut Session,
    state: &mut State,
    run: &mut Run,
    listed: &[String],
    picked: Vec<(Loc, Fetched)>,
) -> Result<()> {
    if session.gmail() {
        for (loc, fetched) in picked {
            let id = fetched.gmail_id.ok_or_else(gmail::incomplete)?;
            state.add(loc, fetched.flags.unwrap_or_default(), None);
            state
                .folder_mut(loc.folder)
                .expect("known location")
                .gmail_ids
                .insert(loc.uid, id);
            run.new.push((loc, fetched));
        }
        return Ok(());
    }
    let mut by_id: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, (_, fetched)) in picked.iter().enumerate() {
        if let Some(id) = fetched.header.as_deref().and_then(headers::message_id) {
            by_id.entry(id).or_default().push(i);
        }
    }
    let ids: Vec<&str> = by_id.keys().map(String::as_str).collect();
    let found = find_known_copies(session, state, listed, &ids).await?;

    let mut alias_of: BTreeMap<usize, Loc> = BTreeMap::new();
    for (id, members) in &by_id {
        let existing = found.get(id).map(|loc| state.canonical(*loc));
        let canonical = existing.unwrap_or(picked[members[0]].0);
        let first_alias = usize::from(existing.is_none());
        for &m in &members[first_alias..] {
            alias_of.insert(m, canonical);
        }
    }
    for (i, (loc, fetched)) in picked.into_iter().enumerate() {
        let flags = fetched.flags.unwrap_or_default();
        match alias_of.get(&i) {
            Some(&canonical) => {
                state.add(loc, flags, Some(canonical));
                run.moved.insert(canonical);
            }
            None => {
                state.add(loc, flags, None);
                run.new.push((loc, fetched));
            }
        }
    }
    Ok(())
}

/// A copy the source already knows for each Message-ID that has one.
///
/// Only mailboxes with known copies are searched. Copies the source does not know yet need no
/// search: when a later call fetches one, its search finds the copy that names the Message.
/// Mailboxes that did not change must still be searched: a copy into Archive of an unchanged
/// inbox Message must join that Message.
async fn find_known_copies(
    session: &mut Session,
    state: &State,
    listed: &[String],
    ids: &[&str],
) -> Result<BTreeMap<String, Loc>> {
    let mut found: BTreeMap<String, Loc> = BTreeMap::new();
    for path in listed {
        let wanted: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| !found.contains_key(*id))
            .collect();
        if wanted.is_empty() {
            break;
        }
        let Some(folder) = state.by_path(path).filter(|f| !f.known.is_empty()) else {
            continue;
        };
        let id = folder.id;
        let Some(mailbox) = examine(session, path).await? else {
            continue;
        };
        if mailbox.uidvalidity != folder.uidvalidity {
            return Err(Error::CursorExpired(
                "the mailbox changed during copy lookup".into(),
            ));
        }
        for copy in copies_selected(session, &wanted).await? {
            let loc = Loc {
                folder: id,
                uid: copy.uid,
            };
            if state.is_known(loc) {
                found.entry(copy.message_id).or_insert(loc);
            }
        }
    }
    Ok(found)
}

/// A message in one mailbox with a wanted Message-ID.
pub(crate) struct Copy {
    pub(crate) uid: u32,
    pub(crate) message_id: String,
}

/// The messages in `path` with one of the Message-IDs. `None` when the server refuses to open
/// the mailbox. A Message-ID that is not printable ASCII is not searched: its copies stay apart.
pub(crate) async fn copies_in(
    session: &mut Session,
    path: &str,
    ids: &[&str],
) -> Result<Option<Vec<Copy>>> {
    if examine(session, path).await?.is_none() {
        return Ok(None);
    }
    Ok(Some(copies_selected(session, ids).await?))
}

async fn copies_selected(session: &mut Session, ids: &[&str]) -> Result<Vec<Copy>> {
    let ids: Vec<&str> = ids
        .iter()
        .copied()
        .filter(|id| id.bytes().all(|b| (0x20..0x7f).contains(&b)))
        .collect();
    let mut hits: Vec<u32> = Vec::new();
    for batch in ids.chunks(SEARCH_BATCH) {
        hits.extend(session.uid_search(message_id_search(batch)).await?);
    }
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    let set: UidSet = hits.into_iter().collect();
    let answer = session
        .uid_fetch(
            &set.to_string(),
            "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])",
            None,
            Budget::Listing,
        )
        .await?;
    let copies = answer
        .messages
        .into_iter()
        .filter_map(|fetched| {
            // The search matches substrings; the header must match exactly.
            let message_id = fetched.header.as_deref().and_then(headers::message_id)?;
            ids.contains(&message_id.as_str()).then_some(Copy {
                uid: fetched.uid,
                message_id,
            })
        })
        .collect();
    Ok(copies)
}

/// `UID SEARCH OR OR HEADER Message-ID "a" HEADER Message-ID "b" HEADER Message-ID "c"`.
fn message_id_search(ids: &[&str]) -> Command {
    let mut search = Command::search();
    for _ in 1..ids.len() {
        search = search.raw("OR");
    }
    for id in ids {
        search = search.raw("HEADER Message-ID").string(id);
    }
    search
}

/// Moves the mailbox's marks after the picks. Returns true when it has more to report.
fn advance(state: &mut State, scan: &Scan, taken: usize) -> bool {
    let Some(folder) = state.folder_mut(scan.id) else {
        return false;
    };
    let all_above = taken >= scan.above;
    // New UIDs left for later must come back from CHANGEDSINCE, so the marks stay.
    if all_above {
        folder.modseq = scan.mailbox.highest_modseq.unwrap_or(0);
        folder.uidnext = scan.mailbox.uidnext;
    }
    if let Some(low) = scan.window_low {
        let waiting = scan.candidates.len() - scan.above;
        let taken_waiting = taken.saturating_sub(scan.above);
        if taken_waiting == waiting {
            folder.below = low;
        } else if taken_waiting > 0 {
            folder.below = scan.candidates[scan.above + taken_waiting - 1].uid;
        }
    }
    let more = !all_above || folder.below > 1 || taken < scan.candidates.len();
    folder.exists = (!more).then_some(scan.mailbox.exists);
    if !more && scan.checked.is_some() {
        folder.checked = scan.checked;
    }
    more
}
