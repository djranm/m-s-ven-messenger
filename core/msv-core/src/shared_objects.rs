//! Conversation-owned shared objects. Payloads and snapshots go inside MLS application
//! content; storage bytes belong in the encrypted local database or encrypted backup.
//!
//! Wire v1 signs typed operations and their causal parents, not arbitrary Automerge
//! bytes. Each replica derives one Automerge change on that causal branch, then merges
//! it. This makes schema/author validation independent of delivery order, and lets a
//! relayed snapshot retain the original authors' signatures, including poll votes.

use std::collections::{BTreeMap, BTreeSet};

use automerge::transaction::Transactable;
use automerge::{
    ActorId, AutoCommit, ChangeHash, ObjId, ObjType, ROOT, ReadDoc, TextEncoding, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::keys::{AccountKey, Id, random_bytes, verify_account_sig};

pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_NOTE_BYTES: usize = 16 << 10;
pub const MAX_CHECKLIST_ITEMS: usize = 128;
pub const MAX_ITEM_BYTES: usize = 512;
pub const MAX_REMINDER_DETAILS_BYTES: usize = 4096;
pub const MAX_POLL_OPTIONS: usize = 16;
pub const MAX_CHANGE_BYTES: usize = 128 << 10;
/// Leaves room for Content framing, padding and MLS overhead under the default relay limit.
pub const MAX_SNAPSHOT_BYTES: usize = 184 << 10;
pub const MAX_HISTORY_CHANGES: usize = 512;
pub const MAX_HISTORY_BYTES: usize = 4 << 20;
const MAX_PARENTS: usize = 128;
const MAX_PENDING_CHANGES: usize = 64;
const MAX_PENDING_BYTES: usize = 1 << 20;
const MAX_DUE_AT_MS: i64 = 253_402_300_799_999; // End of year 9999, UTC.
const SIGNATURE_BYTES: usize = 3309; // ML-DSA-65.
const CTX_CHANGE: &str = "msv/shared-object/v1";
const CHANGE_MAGIC: &[u8; 4] = b"MSC\x01";
const SNAPSHOT_MAGIC: &[u8; 4] = b"MSS\x01";
const REPAIR_MAGIC: &[u8; 4] = b"MSR\x01";
pub(crate) const MAX_REPAIR_BYTES: usize = MAX_SNAPSHOT_BYTES;
pub(crate) const MAX_REPAIR_CHANGES: usize = 8;
const LOCAL_MAGIC: &[u8; 4] = b"MSL\x01";

pub(crate) type ChangeId = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistItem {
    /// Generate a fresh ID (e.g. `keys::new_uuid_v7`) for each item, and do not reuse it.
    pub id: Id,
    pub text: String,
    pub checked: bool,
    /// Account ID, independent of the item's author or the assignee's devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_id: Option<Id>,
    /// Due date in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedObjectInit {
    Note {
        title: String,
        text: String,
    },
    Checklist {
        title: String,
        items: Vec<ChecklistItem>,
    },
    Reminder {
        title: String,
        details: String,
        due_at_ms: i64,
    },
    Poll {
        question: String,
        options: Vec<String>,
        multiple: bool,
        hide_results_until_close: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedObjectEdit {
    Rename {
        title: String,
    },
    /// Offsets count Unicode scalar values, not UTF-8 bytes or grapheme clusters.
    NoteSplice {
        start: u32,
        delete: u32,
        insert: String,
    },
    ChecklistAdd {
        item: ChecklistItem,
    },
    /// Omitted values leave fields unchanged. A clear flag cannot accompany a new
    /// value for the same field.
    ChecklistUpdate {
        id: Id,
        text: Option<String>,
        checked: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee_id: Option<Id>,
        #[serde(default, skip_serializing_if = "is_false")]
        clear_assignee: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "is_false")]
        clear_due: bool,
    },
    ChecklistRemove {
        id: Id,
    },
    ReminderUpdate {
        details: Option<String>,
        due_at_ms: Option<i64>,
        completed: Option<bool>,
    },
    /// Zero-based option indices, or an empty vector to retract your own ballot.
    Vote {
        choices: Vec<u16>,
    },
    /// Only the creator can close. Results freeze at the causal state seen by the close.
    ClosePoll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollBallot {
    pub author: Id,
    pub choices: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedObjectView {
    Note {
        title: String,
        text: String,
    },
    Checklist {
        title: String,
        items: Vec<ChecklistItem>,
    },
    Reminder {
        title: String,
        details: String,
        due_at_ms: i64,
        completed: bool,
    },
    Poll {
        question: String,
        options: Vec<String>,
        multiple: bool,
        hide_results_until_close: bool,
        closed: bool,
        /// `None` until close if results are hidden. This is a presentation rule,
        /// not cryptographic secrecy from conversation members.
        ballots: Option<Vec<PollBallot>>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Create { nonce: Id, init: SharedObjectInit },
    Edit(SharedObjectEdit),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    author: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<[u8; 32]>,
    parents: Vec<ChangeId>,
    action: Action,
}

#[derive(Clone)]
struct Record {
    id: ChangeId,
    op: Operation,
    bytes: Vec<u8>,
}

struct Signed<'a> {
    signature: &'a [u8],
    body: &'a [u8],
}

impl<'a> Signed<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if !(CHANGE_MAGIC.len() + SIGNATURE_BYTES + 1..=MAX_CHANGE_BYTES).contains(&bytes.len())
            || !bytes.starts_with(CHANGE_MAGIC)
        {
            return Err(invalid("bad change framing or size"));
        }
        let (signature, body) = bytes[CHANGE_MAGIC.len()..].split_at(SIGNATURE_BYTES);
        Ok(Self { signature, body })
    }

    fn verify(self, conv: Id, object: Id, aik: &[u8]) -> Result<()> {
        verify_account_sig(
            aik,
            CTX_CHANGE,
            &transcript(conv, object, self.body),
            self.signature,
        )
    }
}

impl Record {
    fn parse(conv: Id, object: Id, bytes: &[u8]) -> Result<Self> {
        let signed = Signed::parse(bytes)?;
        let op: Operation = serde_json::from_slice(signed.body)
            .map_err(|_| invalid("malformed typed operation"))?;
        let id = Sha256::digest(signed.body).into();
        if op.author == [0; 16]
            || op.parents.len() > MAX_PARENTS
            || !op.parents.windows(2).all(|p| p[0] < p[1])
            || op.parents.contains(&id)
        {
            return Err(invalid("bad author or causal parents"));
        }
        match &op.action {
            Action::Create { init, .. } => {
                // The ID commits to the unique genesis, so another MLS member cannot
                // substitute even a correctly signed creation for this object.
                if !op.parents.is_empty() || object != genesis_id(conv, signed.body) {
                    return Err(invalid("creation does not match object ID"));
                }
                init.validate()?;
            }
            Action::Edit(edit) => {
                if op.parents.is_empty() {
                    return Err(invalid("edit requires causal parents"));
                }
                edit.validate()?;
            }
        }
        Ok(Self {
            id,
            op,
            bytes: bytes.to_vec(),
        })
    }
}

#[derive(Clone)]
struct Applied {
    record: Record,
    head: ChangeHash,
    depth: usize,
}

/// Replicated state for one conversation/object pair. Returned byte buffers are
/// plaintext application payloads: let MLS encrypt them, never send them directly.
#[derive(Clone)]
pub struct SharedObject {
    conv: Id,
    object: Id,
    doc: AutoCommit,
    heads: BTreeSet<ChangeId>,
    applied: BTreeMap<ChangeId, Applied>,
    pending: BTreeMap<ChangeId, Record>,
    applied_bytes: usize,
    pending_bytes: usize,
}

impl SharedObject {
    pub fn empty(conv: Id, object: Id) -> Self {
        Self {
            conv,
            object,
            doc: AutoCommit::new_with_encoding(TextEncoding::UnicodeCodePoint),
            heads: BTreeSet::new(),
            applied: BTreeMap::new(),
            pending: BTreeMap::new(),
            applied_bytes: LOCAL_MAGIC.len(),
            pending_bytes: 0,
        }
    }

    pub fn create(
        conv: Id,
        author: Id,
        aik: &AccountKey,
        init: SharedObjectInit,
    ) -> Result<(Self, Vec<u8>)> {
        Self::create_scoped(conv, author, aik, init, None)
    }

    pub(crate) fn create_scoped(
        conv: Id,
        author: Id,
        aik: &AccountKey,
        init: SharedObjectInit,
        scope: Option<[u8; 32]>,
    ) -> Result<(Self, Vec<u8>)> {
        init.validate()?;
        let body = encode(&Operation {
            author,
            scope,
            parents: vec![],
            action: Action::Create {
                nonce: random_bytes(),
                init,
            },
        })?;
        let object = genesis_id(conv, &body);
        let bytes = sign(conv, object, aik, &body)?;
        let mut state = Self::empty(conv, object);
        state.accept(Record::parse(conv, object, &bytes)?)?;
        Ok((state, bytes))
    }

    pub fn id(&self) -> Id {
        self.object
    }

    /// Signs an edit as the local account. No state changes on failure.
    pub fn edit(
        &mut self,
        author: Id,
        aik: &AccountKey,
        edit: SharedObjectEdit,
    ) -> Result<Vec<u8>> {
        self.edit_scoped(author, aik, edit, None)
    }

    pub(crate) fn edit_scoped(
        &mut self,
        author: Id,
        aik: &AccountKey,
        edit: SharedObjectEdit,
        scope: Option<[u8; 32]>,
    ) -> Result<Vec<u8>> {
        edit.validate()?;
        if self.heads.is_empty() || self.heads.len() > MAX_PARENTS {
            return Err(invalid("missing state or too many concurrent heads"));
        }
        let body = encode(&Operation {
            author,
            scope,
            parents: self.heads.iter().copied().collect(),
            action: Action::Edit(edit),
        })?;
        let bytes = sign(self.conv, self.object, aik, &body)?;
        let record = Record::parse(self.conv, self.object, &bytes)?;
        let mut next = self.clone();
        if !next.accept(record)? {
            return Err(invalid("duplicate local edit"));
        }
        *self = next;
        Ok(bytes)
    }

    /// `sender` and `sender_aik` must come from verified MLS identity and the trusted
    /// identity store. `true` means persist, even if waiting for causal parents.
    pub fn apply_change(&mut self, sender: Id, sender_aik: &[u8], bytes: &[u8]) -> Result<bool> {
        let record = Record::parse(self.conv, self.object, bytes)?;
        if record.op.author != sender {
            return Err(CoreError::forbidden(
                "shared object author differs from MLS sender",
            ));
        }
        if self
            .record(&record.id)
            .is_some_and(|known| known.bytes == bytes)
        {
            return Ok(false);
        }
        Signed::parse(bytes)?.verify(self.conv, self.object, sender_aik)?;
        let mut next = self.clone();
        let changed = next.accept(record)?;
        *self = next;
        Ok(changed)
    }

    /// Live changes bind to the exact MLS group state and sender device. Never
    /// buffer an edit whose dependencies haven't been authorized locally: a
    /// newly joined device/account cannot obtain them through live traffic.
    pub(crate) fn apply_live(
        &mut self,
        sender: Id,
        sender_aik: &[u8],
        scope: [u8; 32],
        create: bool,
        bytes: &[u8],
    ) -> Result<bool> {
        let record = Record::parse(self.conv, self.object, bytes)?;
        if record.op.scope != Some(scope)
            || matches!(record.op.action, Action::Create { .. }) != create
        {
            return Err(CoreError::forbidden(
                "wrong shared object change or MLS scope",
            ));
        }
        if !self.ready(&record) {
            return Err(invalid("shared object edit is missing known history"));
        }
        self.apply_change(sender, sender_aik, bytes)
    }

    pub(crate) fn live_scope(bytes: &[u8]) -> Result<Option<[u8; 32]>> {
        let signed = Signed::parse(bytes)?;
        let op: Operation = serde_json::from_slice(signed.body)
            .map_err(|_| invalid("malformed typed operation"))?;
        Ok(op.scope)
    }

    fn genesis(&self) -> Option<&Record> {
        self.applied
            .values()
            .find(|entry| entry.depth == 0)
            .map(|entry| &entry.record)
    }

    pub(crate) fn creator(&self) -> Option<Id> {
        self.genesis().map(|record| record.op.author)
    }

    pub(crate) fn change_id(bytes: &[u8]) -> Result<ChangeId> {
        Ok(Sha256::digest(Signed::parse(bytes)?.body).into())
    }

    /// Selection is by IDs independently recorded at local relay confirmation,
    /// not by author alone (a backup can contain edits from our other devices).
    pub(crate) fn repair_chunk(
        &self,
        sender: Id,
        scope: [u8; 32],
        ids: impl IntoIterator<Item = ChangeId>,
    ) -> (zeroize::Zeroizing<Vec<u8>>, Vec<ChangeId>) {
        let mut chunk = zeroize::Zeroizing::new(REPAIR_MAGIC.to_vec());
        let mut included = Vec::new();
        for id in ids.into_iter().take(MAX_REPAIR_CHANGES) {
            let Some(applied) = self.applied.get(&id) else {
                continue;
            };
            let record = &applied.record;
            if record.op.author != sender
                || record.op.scope != Some(scope)
                || !matches!(record.op.action, Action::Edit(_))
            {
                continue;
            }
            if chunk.len() + framed_len(record) > MAX_REPAIR_BYTES {
                break;
            }
            append_record(&mut chunk, record);
            included.push(id);
        }
        (chunk, included)
    }

    /// Strict causal replay: no network pending state, no genesis, and no
    /// partial batches. The sender retries bounded chunks in confirmation order.
    pub(crate) fn apply_repair(
        &mut self,
        sender: Id,
        aik: &[u8],
        scope: [u8; 32],
        bytes: &[u8],
    ) -> Result<bool> {
        if self.genesis().is_none() || !self.pending.is_empty() {
            return Err(invalid("repair requires a complete local base with genesis"));
        }
        let records = parse_bundle(self.conv, self.object, bytes, REPAIR_MAGIC, MAX_REPAIR_BYTES)?;
        let mut next = self.clone();
        let mut changed = false;
        let mut seen = BTreeSet::new();
        for record in records {
            if record.op.author != sender
                || record.op.scope != Some(scope)
                || !matches!(record.op.action, Action::Edit(_))
            {
                return Err(CoreError::forbidden(
                    "wrong shared object repair origin or scope",
                ));
            }
            Signed::parse(&record.bytes)?.verify(self.conv, self.object, aik)?;
            if !seen.insert(record.id) || !next.ready(&record) {
                return Err(invalid("duplicate repair record or missing causal history"));
            }
            if !next.applied.contains_key(&record.id) {
                next.apply_ready(record)?;
                changed = true;
            }
        }
        *self = next;
        Ok(changed)
    }

    pub(crate) fn update_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>> {
        self.genesis_key(b"msv/shared-object/update-key/v1")
    }

    pub(crate) fn repair_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>> {
        self.genesis_key(b"msv/shared-object/repair-key/v1")
    }

    /// The genesis includes a private random nonce. Neither the public card ID
    /// nor any of the signed operation's causal parent hashes reveals these keys.
    fn genesis_key(&self, domain: &[u8]) -> Result<zeroize::Zeroizing<[u8; 32]>> {
        let genesis = self.genesis().ok_or_else(schema)?;
        let signed = Signed::parse(&genesis.bytes)?;
        Ok(zeroize::Zeroizing::new(
            Sha256::new()
                .chain_update(domain)
                .chain_update(self.conv)
                .chain_update(self.object)
                .chain_update(signed.body)
                .finalize()
                .into(),
        ))
    }

    /// Merge a snapshot (or one snapshot fragment). Lookup must supply each original
    /// author's trusted AIK only if that author is eligible for this conversation, not
    /// accept identity keys asserted by a snapshot relay. Unknown or ineligible authors,
    /// bad signatures and invalid applicable edits fail atomically.
    pub fn merge_snapshot(
        &mut self,
        bytes: &[u8],
        mut lookup: impl FnMut(&Id) -> Result<Option<Vec<u8>>>,
    ) -> Result<bool> {
        let records = parse_bundle(
            self.conv,
            self.object,
            bytes,
            SNAPSHOT_MAGIC,
            MAX_SNAPSHOT_BYTES,
        )?;
        let mut keys = BTreeMap::new();
        let mut next = self.clone();
        let mut changed = false;
        let mut incoming = BTreeSet::new();
        let mut rejected = BTreeSet::new();
        for record in records {
            let author = record.op.author;
            // Exact bytes already authenticated when first accepted need no new lookup.
            if next
                .record(&record.id)
                .is_some_and(|known| known.bytes == record.bytes)
            {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(e) = keys.entry(author) {
                let key = lookup(&author)?
                    .ok_or_else(|| CoreError::forbidden("unknown shared object author"))?;
                e.insert(key);
            }
            Signed::parse(&record.bytes)?.verify(self.conv, self.object, &keys[&author])?;
            incoming.insert(record.id);
            changed |= next.ingest(record)?;
            next.drain_pending(&mut rejected)?;
        }
        if !incoming.is_disjoint(&rejected) {
            return Err(invalid("snapshot contains an invalid edit"));
        }
        *self = next;
        Ok(changed)
    }

    /// Single-message snapshot. Use `snapshot_chunks` when the history no longer fits.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        let mut chunks = self.snapshot_chunks()?;
        if chunks.len() != 1 {
            return Err(invalid("snapshot requires multiple messages"));
        }
        Ok(chunks.pop().expect("exactly one chunk"))
    }

    /// Emits bounded snapshots of validated history in causal order, suitable for
    /// relaying to another conversation member. Send in order; receivers accept
    /// out-of-order fragments up to a bounded incomplete-history budget.
    pub fn snapshot_chunks(&self) -> Result<Vec<Vec<u8>>> {
        if self.applied.is_empty() {
            return Err(invalid("cannot snapshot an object before creation"));
        }
        let mut chunks = vec![SNAPSHOT_MAGIC.to_vec()];
        for applied in self.ordered() {
            let chunk = chunks.last_mut().expect("at least one chunk");
            if chunk.len() + framed_len(&applied.record) > MAX_SNAPSHOT_BYTES {
                chunks.push(SNAPSHOT_MAGIC.to_vec());
            }
            append_record(
                chunks.last_mut().expect("at least one chunk"),
                &applied.record,
            );
        }
        Ok(chunks)
    }

    /// Local encrypted-storage encoding, including authenticated incomplete history.
    pub fn save(&self) -> Result<Vec<u8>> {
        let total = self.applied_bytes + self.pending_bytes;
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(LOCAL_MAGIC);
        for applied in self.ordered() {
            append_record(&mut bytes, &applied.record);
        }
        for record in self.pending.values() {
            append_record(&mut bytes, record);
        }
        debug_assert_eq!(bytes.len(), total);
        Ok(bytes)
    }

    /// Only load previously accepted local data (including authenticated backups).
    /// Network payloads must go through `apply_change` or `merge_snapshot` instead.
    pub fn load_local(conv: Id, object: Id, bytes: &[u8]) -> Result<Self> {
        let mut state = Self::empty(conv, object);
        let limit = MAX_HISTORY_BYTES + MAX_PENDING_BYTES;
        for record in parse_bundle(conv, object, bytes, LOCAL_MAGIC, limit)? {
            state.accept(record)?;
        }
        Ok(state)
    }

    pub fn view(&self) -> Result<Option<SharedObjectView>> {
        use SharedObjectView::*;
        let d = &self.doc;
        let Some(kind) = d.get(ROOT, "kind").map_err(crdt)? else {
            return Ok(None);
        };
        let title = string(d, &ROOT, "title")?;
        Ok(Some(match kind.0.as_str() {
            Some("note") => Note {
                title,
                text: d
                    .text(obj(d, &ROOT, "text", ObjType::Text)?)
                    .map_err(crdt)?,
            },
            Some("checklist") => {
                let items = obj(d, &ROOT, "items", ObjType::Map)?;
                let mut view = Vec::new();
                for key in d.keys(&items) {
                    let item = obj(d, &items, &key, ObjType::Map)?;
                    view.push(ChecklistItem {
                        id: parse_id(&key)?,
                        text: string(d, &item, "text")?,
                        checked: boolean(d, &item, "checked")?,
                        assignee_id: optional_field(d, &item, "assignee_id")?
                            .map(|v| {
                                v.as_bytes()
                                    .and_then(|bytes| bytes.try_into().ok())
                                    .ok_or_else(schema)
                            })
                            .transpose()?,
                        due_at_ms: optional_field(d, &item, "due_at_ms")?
                            .map(|v| v.as_i64().ok_or_else(schema))
                            .transpose()?,
                    });
                }
                Checklist { title, items: view }
            }
            Some("reminder") => Reminder {
                title,
                details: string(d, &ROOT, "details")?,
                due_at_ms: field(d, &ROOT, "due_at_ms")?.as_i64().ok_or_else(schema)?,
                completed: boolean(d, &ROOT, "completed")?,
            },
            Some("poll") => {
                let options = obj(d, &ROOT, "options", ObjType::List)?;
                let options = (0..d.length(&options))
                    .map(|i| string(d, &options, i))
                    .collect::<Result<Vec<_>>>()?;
                let hide = boolean(d, &ROOT, "hide")?;
                let close = d.get(ROOT, "close").map_err(crdt)?;
                let closed = close.is_some();
                let ballots = if hide && !closed {
                    None
                } else {
                    let heads = match close {
                        Some((value, _)) => {
                            let hash: ChangeId = value
                                .as_bytes()
                                .ok_or_else(schema)?
                                .try_into()
                                .map_err(|_| schema())?;
                            self.crdt_parents(&self.applied.get(&hash).ok_or_else(schema)?.record)?
                        }
                        None => self.heads.iter().map(|id| self.applied[id].head).collect(),
                    };
                    Some(ballots(d, &heads)?)
                };
                Poll {
                    question: title,
                    options,
                    multiple: boolean(d, &ROOT, "multiple")?,
                    hide_results_until_close: hide,
                    closed,
                    ballots,
                }
            }
            _ => return Err(schema()),
        }))
    }

    fn record(&self, id: &ChangeId) -> Option<&Record> {
        self.applied
            .get(id)
            .map(|a| &a.record)
            .or_else(|| self.pending.get(id))
    }

    fn known(&self, id: &ChangeId) -> bool {
        self.record(id).is_some()
    }

    fn ready(&self, record: &Record) -> bool {
        record
            .op
            .parents
            .iter()
            .all(|id| self.applied.contains_key(id))
    }

    fn accept(&mut self, record: Record) -> Result<bool> {
        if !self.ingest(record)? {
            return Ok(false);
        }
        self.drain_pending(&mut BTreeSet::new())?;
        Ok(true)
    }

    fn ingest(&mut self, record: Record) -> Result<bool> {
        if self.known(&record.id) {
            return Ok(false);
        }
        let size = framed_len(&record);
        if self.ready(&record) {
            self.apply_ready(record)?;
        } else {
            // Incomplete edits cannot consume the budget reserved for their parents.
            if self.pending.len() >= MAX_PENDING_CHANGES
                || self.pending_bytes + size > MAX_PENDING_BYTES
            {
                return Err(invalid("incomplete history limit reached"));
            }
            self.pending.insert(record.id, record);
            self.pending_bytes += size;
        }
        Ok(true)
    }

    fn drain_pending(&mut self, rejected: &mut BTreeSet<ChangeId>) -> Result<()> {
        // Pending operations can pass standalone validation yet fail when their
        // parents arrive. Evict them (and their queued descendants), not the parent.
        while let Some((&id, _)) = self
            .pending
            .iter()
            .find(|(_, r)| self.ready(r) || r.op.parents.iter().any(|p| rejected.contains(p)))
        {
            let record = self.pending.remove(&id).ok_or_else(schema)?;
            self.pending_bytes -= framed_len(&record);
            if record.op.parents.iter().any(|p| rejected.contains(p))
                || self.apply_ready(record).is_err()
            {
                rejected.insert(id);
            }
        }
        Ok(())
    }

    fn crdt_parents(&self, record: &Record) -> Result<Vec<ChangeHash>> {
        let mut parents = record
            .op
            .parents
            .iter()
            .map(|p| self.applied.get(p).map(|a| a.head).ok_or_else(schema))
            .collect::<Result<Vec<_>>>()?;
        parents.sort_unstable();
        Ok(parents)
    }

    fn apply_ready(&mut self, record: Record) -> Result<()> {
        let size = framed_len(&record);
        if self.applied.len() >= MAX_HISTORY_CHANGES
            || self.applied_bytes + size > MAX_HISTORY_BYTES
        {
            return Err(invalid("history limit reached"));
        }
        let parents = self.crdt_parents(&record)?;
        let fast_forward = record.op.parents.iter().eq(self.heads.iter());
        let mut branch = if fast_forward {
            self.doc.clone()
        } else {
            self.doc.fork_at(&parents).map_err(crdt)?
        };
        let mut branch_heads = branch.get_heads();
        branch_heads.sort_unstable();
        if branch_heads != parents {
            return Err(invalid("causal parents must be branch heads"));
        }
        // A unique actor per signed operation avoids same-account multi-device actor
        // collisions; the fixed time and actor keep derived operation IDs deterministic.
        branch.set_actor(ActorId::from(record.id));
        match &record.op.action {
            Action::Create { init, .. } => initialize(&mut branch, record.op.author, init)?,
            Action::Edit(edit) => apply_edit(&mut branch, &record, edit)?,
        }
        let head = branch
            .commit()
            .unwrap_or_else(|| branch.empty_change(Default::default()));
        if fast_forward {
            self.doc = branch;
        } else {
            let change = branch.get_change_by_hash(&head).ok_or_else(schema)?;
            self.doc.apply_changes([change]).map_err(crdt)?;
        }
        let depth = record
            .op
            .parents
            .iter()
            .map(|p| self.applied[p].depth + 1)
            .max()
            .unwrap_or(0);
        for parent in &record.op.parents {
            self.heads.remove(parent);
        }
        self.heads.insert(record.id);
        self.applied_bytes += size;
        self.applied.insert(
            record.id,
            Applied {
                record,
                head,
                depth,
            },
        );
        Ok(())
    }

    fn ordered(&self) -> Vec<&Applied> {
        let mut entries: Vec<_> = self.applied.values().collect();
        entries.sort_unstable_by_key(|a| (a.depth, a.record.id));
        entries
    }
}

impl SharedObjectInit {
    fn validate(&self) -> Result<()> {
        use SharedObjectInit::*;
        match self {
            Note { title, text } => {
                label(title, MAX_TITLE_BYTES)?;
                bounded(text, MAX_NOTE_BYTES)?;
            }
            Checklist { title, items } => {
                label(title, MAX_TITLE_BYTES)?;
                let ids: BTreeSet<_> = items.iter().map(|i| i.id).collect();
                if items.len() > MAX_CHECKLIST_ITEMS || ids.len() != items.len() {
                    return Err(invalid("too many checklist items or duplicate item IDs"));
                }
                for item in items {
                    validate_item(item)?;
                }
            }
            Reminder {
                title,
                details,
                due_at_ms,
            } => {
                label(title, MAX_TITLE_BYTES)?;
                bounded(details, MAX_REMINDER_DETAILS_BYTES)?;
                due(*due_at_ms)?;
            }
            Poll {
                question, options, ..
            } => {
                label(question, MAX_TITLE_BYTES)?;
                if !(2..=MAX_POLL_OPTIONS).contains(&options.len())
                    || options
                        .iter()
                        .map(|s| s.trim())
                        .collect::<BTreeSet<_>>()
                        .len()
                        != options.len()
                {
                    return Err(invalid("poll needs 2–16 distinct options"));
                }
                for option in options {
                    label(option, MAX_TITLE_BYTES)?;
                }
            }
        }
        Ok(())
    }
}

impl SharedObjectEdit {
    fn validate(&self) -> Result<()> {
        use SharedObjectEdit::*;
        match self {
            Rename { title } => label(title, MAX_TITLE_BYTES),
            NoteSplice { insert, delete, .. } => {
                if insert.is_empty() && *delete == 0 {
                    return Err(invalid("empty note splice"));
                }
                bounded(insert, MAX_NOTE_BYTES)
            }
            ChecklistAdd { item } => validate_item(item),
            ChecklistUpdate {
                id,
                text,
                checked,
                assignee_id,
                clear_assignee,
                due_at_ms,
                clear_due,
            } => {
                if *id == [0; 16]
                    || (text.is_none()
                        && checked.is_none()
                        && assignee_id.is_none()
                        && !clear_assignee
                        && due_at_ms.is_none()
                        && !clear_due)
                {
                    return Err(invalid("missing checklist ID or update"));
                }
                if (*clear_assignee && assignee_id.is_some()) || (*clear_due && due_at_ms.is_some())
                {
                    return Err(invalid("cannot set and clear the same checklist field"));
                }
                if let Some(text) = text {
                    label(text, MAX_ITEM_BYTES)?;
                }
                validate_checklist_metadata(*assignee_id, *due_at_ms)
            }
            ChecklistRemove { id } => {
                if *id == [0; 16] {
                    Err(invalid("missing checklist ID"))
                } else {
                    Ok(())
                }
            }
            ReminderUpdate {
                details,
                due_at_ms,
                completed,
            } => {
                if details.is_none() && due_at_ms.is_none() && completed.is_none() {
                    return Err(invalid("empty reminder update"));
                }
                if let Some(details) = details {
                    bounded(details, MAX_REMINDER_DETAILS_BYTES)?;
                }
                if let Some(t) = due_at_ms {
                    due(*t)?;
                }
                Ok(())
            }
            Vote { choices } => {
                if choices.len() > MAX_POLL_OPTIONS
                    || choices.iter().any(|&i| i as usize >= MAX_POLL_OPTIONS)
                    || choices.iter().collect::<BTreeSet<_>>().len() != choices.len()
                {
                    return Err(invalid("too many, duplicate or out-of-range choices"));
                }
                Ok(())
            }
            ClosePoll => Ok(()),
        }
    }
}

fn initialize(d: &mut AutoCommit, author: Id, init: &SharedObjectInit) -> Result<()> {
    use SharedObjectInit::*;
    let (kind, title) = match init {
        Note { title, .. } => ("note", title),
        Checklist { title, .. } => ("checklist", title),
        Reminder { title, .. } => ("reminder", title),
        Poll { question, .. } => ("poll", question),
    };
    d.put(ROOT, "kind", kind).map_err(crdt)?;
    d.put(ROOT, "title", title.as_str()).map_err(crdt)?;
    d.put(ROOT, "creator", author.to_vec()).map_err(crdt)?;
    match init {
        Note { text, .. } => {
            let obj = d.put_object(ROOT, "text", ObjType::Text).map_err(crdt)?;
            d.splice_text(&obj, 0, 0, text).map_err(crdt)?;
        }
        Checklist { items, .. } => {
            let map = d.put_object(ROOT, "items", ObjType::Map).map_err(crdt)?;
            for item in items {
                add_item(d, &map, item)?;
            }
        }
        Reminder {
            details, due_at_ms, ..
        } => {
            d.put(ROOT, "details", details.as_str()).map_err(crdt)?;
            d.put(ROOT, "due_at_ms", *due_at_ms).map_err(crdt)?;
            d.put(ROOT, "completed", false).map_err(crdt)?;
        }
        Poll {
            options,
            multiple,
            hide_results_until_close,
            ..
        } => {
            let list = d.put_object(ROOT, "options", ObjType::List).map_err(crdt)?;
            for (i, option) in options.iter().enumerate() {
                d.insert(&list, i, option.as_str()).map_err(crdt)?;
            }
            d.put_object(ROOT, "ballots", ObjType::Map).map_err(crdt)?;
            d.put(ROOT, "multiple", *multiple).map_err(crdt)?;
            d.put(ROOT, "hide", *hide_results_until_close)
                .map_err(crdt)?;
        }
    }
    Ok(())
}

// Content caps are checked against the causal branch. Concurrent valid inserts may
// exceed these soft note/item-count caps once merged; keep both edits, and allow
// shrinking the merged value without requiring one oversized repair operation.
fn apply_edit(d: &mut AutoCommit, record: &Record, edit: &SharedObjectEdit) -> Result<()> {
    use SharedObjectEdit::*;
    let kind = string(d, &ROOT, "kind")?;
    match edit {
        Rename { title } if kind != "poll" => d.put(ROOT, "title", title.as_str()).map_err(crdt)?,
        NoteSplice {
            start,
            delete,
            insert,
        } if kind == "note" => {
            let text = obj(d, &ROOT, "text", ObjType::Text)?;
            let old = d.text(&text).map_err(crdt)?;
            let start = *start as usize;
            let delete = *delete as usize;
            let mut offsets = old.char_indices().map(|(i, _)| i).chain([old.len()]);
            let from = offsets
                .nth(start)
                .ok_or_else(|| invalid("note splice out of range"))?;
            let through = if delete == 0 {
                from
            } else {
                offsets
                    .nth(delete - 1)
                    .ok_or_else(|| invalid("note splice out of range"))?
            };
            if old.len() - (through - from) + insert.len() > MAX_NOTE_BYTES.max(old.len()) {
                return Err(invalid("note size limit reached"));
            }
            d.splice_text(&text, start, delete as isize, insert)
                .map_err(crdt)?;
        }
        ChecklistAdd { item } if kind == "checklist" => {
            let items = obj(d, &ROOT, "items", ObjType::Map)?;
            if d.length(&items) >= MAX_CHECKLIST_ITEMS
                || d.get(&items, hex::encode(item.id)).map_err(crdt)?.is_some()
            {
                return Err(invalid("checklist full or item ID already present"));
            }
            add_item(d, &items, item)?;
        }
        ChecklistUpdate {
            id,
            text,
            checked,
            assignee_id,
            clear_assignee,
            due_at_ms,
            clear_due,
        } if kind == "checklist" => {
            let item = checklist_item(d, id)?;
            if let Some(text) = text {
                d.put(&item, "text", text.as_str()).map_err(crdt)?;
            }
            if let Some(checked) = checked {
                d.put(&item, "checked", *checked).map_err(crdt)?;
            }
            if let Some(assignee_id) = assignee_id {
                d.put(&item, "assignee_id", assignee_id.to_vec())
                    .map_err(crdt)?;
            } else if *clear_assignee {
                d.delete(&item, "assignee_id").map_err(crdt)?;
            }
            if let Some(due_at_ms) = due_at_ms {
                d.put(&item, "due_at_ms", *due_at_ms).map_err(crdt)?;
            } else if *clear_due {
                d.delete(&item, "due_at_ms").map_err(crdt)?;
            }
        }
        ChecklistRemove { id } if kind == "checklist" => {
            checklist_item(d, id)?;
            let items = obj(d, &ROOT, "items", ObjType::Map)?;
            d.delete(&items, hex::encode(id)).map_err(crdt)?;
        }
        ReminderUpdate {
            details,
            due_at_ms,
            completed,
        } if kind == "reminder" => {
            if let Some(details) = details {
                d.put(ROOT, "details", details.as_str()).map_err(crdt)?;
            }
            if let Some(due_at_ms) = due_at_ms {
                d.put(ROOT, "due_at_ms", *due_at_ms).map_err(crdt)?;
            }
            if let Some(completed) = completed {
                d.put(ROOT, "completed", *completed).map_err(crdt)?;
            }
        }
        Vote { choices } if kind == "poll" => {
            require_open(d)?;
            let options = obj(d, &ROOT, "options", ObjType::List)?;
            if (!boolean(d, &ROOT, "multiple")? && choices.len() > 1)
                || choices.iter().any(|&i| i as usize >= d.length(&options))
            {
                return Err(invalid("choices do not match poll options"));
            }
            let mut choices: Vec<u8> = choices.iter().map(|&i| i as u8).collect();
            choices.sort_unstable();
            let ballots = obj(d, &ROOT, "ballots", ObjType::Map)?;
            d.put(&ballots, hex::encode(record.op.author), choices)
                .map_err(crdt)?;
        }
        ClosePoll if kind == "poll" => {
            require_open(d)?;
            if field(d, &ROOT, "creator")?.as_bytes() != Some(&record.op.author) {
                return Err(CoreError::forbidden("only the poll creator may close it"));
            }
            d.put(ROOT, "close", record.id.to_vec()).map_err(crdt)?;
        }
        _ => return Err(invalid("edit does not match object type")),
    }
    Ok(())
}

fn require_open(d: &AutoCommit) -> Result<()> {
    if d.get(ROOT, "close").map_err(crdt)?.is_some() {
        return Err(invalid("poll is already closed"));
    }
    Ok(())
}

fn ballots(d: &AutoCommit, heads: &[ChangeHash]) -> Result<Vec<PollBallot>> {
    let map = obj(d, &ROOT, "ballots", ObjType::Map)?;
    let mut ballots = Vec::new();
    for key in d.keys_at(&map, heads) {
        let (value, _) = d
            .get_at(&map, &key, heads)
            .map_err(crdt)?
            .ok_or_else(schema)?;
        let choices = value.as_bytes().ok_or_else(schema)?;
        if !choices.is_empty() {
            ballots.push(PollBallot {
                author: parse_id(&key)?,
                choices: choices.iter().map(|&i| i as u16).collect(),
            });
        }
    }
    Ok(ballots)
}

fn checklist_item(d: &AutoCommit, id: &Id) -> Result<ObjId> {
    let items = obj(d, &ROOT, "items", ObjType::Map)?;
    let key = hex::encode(id);
    if d.get(&items, &key).map_err(crdt)?.is_none() {
        return Err(invalid("no such checklist item"));
    }
    obj(d, &items, &key, ObjType::Map)
}

fn add_item(d: &mut AutoCommit, map: &ObjId, item: &ChecklistItem) -> Result<()> {
    let obj = d
        .put_object(map, hex::encode(item.id), ObjType::Map)
        .map_err(crdt)?;
    d.put(&obj, "text", item.text.as_str()).map_err(crdt)?;
    d.put(&obj, "checked", item.checked).map_err(crdt)?;
    if let Some(assignee_id) = item.assignee_id {
        d.put(&obj, "assignee_id", assignee_id.to_vec())
            .map_err(crdt)?;
    }
    if let Some(due_at_ms) = item.due_at_ms {
        d.put(&obj, "due_at_ms", due_at_ms).map_err(crdt)?;
    }
    Ok(())
}

fn validate_item(item: &ChecklistItem) -> Result<()> {
    if item.id == [0; 16] {
        return Err(invalid("missing checklist ID"));
    }
    label(&item.text, MAX_ITEM_BYTES)?;
    validate_checklist_metadata(item.assignee_id, item.due_at_ms)
}

fn validate_checklist_metadata(assignee_id: Option<Id>, due_at_ms: Option<i64>) -> Result<()> {
    if assignee_id == Some([0; 16]) {
        return Err(invalid("missing assignee account ID"));
    }
    if let Some(t) = due_at_ms {
        due(t)?;
    }
    Ok(())
}

fn optional_field<'a>(
    d: &'a AutoCommit,
    id: &ObjId,
    key: impl Into<automerge::Prop>,
) -> Result<Option<Value<'a>>> {
    Ok(d.get(id, key).map_err(crdt)?.map(|(value, _)| value))
}

fn field<'a>(d: &'a AutoCommit, id: &ObjId, key: impl Into<automerge::Prop>) -> Result<Value<'a>> {
    optional_field(d, id, key)?.ok_or_else(schema)
}

fn obj(d: &AutoCommit, id: &ObjId, key: &str, kind: ObjType) -> Result<ObjId> {
    match d.get(id, key).map_err(crdt)? {
        Some((Value::Object(actual), id)) if actual == kind => Ok(id),
        _ => Err(schema()),
    }
}

fn string(d: &AutoCommit, id: &ObjId, key: impl Into<automerge::Prop>) -> Result<String> {
    field(d, id, key)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(schema)
}

fn boolean(d: &AutoCommit, id: &ObjId, key: &str) -> Result<bool> {
    field(d, id, key)?.as_bool().ok_or_else(schema)
}

fn parse_id(hex: &str) -> Result<Id> {
    let mut id = [0; 16];
    hex::decode_to_slice(hex, &mut id).map_err(|_| schema())?;
    Ok(id)
}

fn bounded(s: &str, max: usize) -> Result<()> {
    if s.len() > max || s.contains('\0') {
        Err(invalid("invalid or oversized text"))
    } else {
        Ok(())
    }
}

fn label(s: &str, max: usize) -> Result<()> {
    bounded(s, max)?;
    if s.trim().is_empty() {
        Err(invalid("label cannot be blank"))
    } else {
        Ok(())
    }
}

fn due(t: i64) -> Result<()> {
    if (1..=MAX_DUE_AT_MS).contains(&t) {
        Ok(())
    } else {
        Err(invalid("due date out of range"))
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn invalid(message: &str) -> CoreError {
    CoreError::invalid(format!("shared object: {message}"))
}

fn crdt(e: automerge::AutomergeError) -> CoreError {
    CoreError::invalid(format!("shared object CRDT: {e}"))
}

fn schema() -> CoreError {
    invalid("unexpected document schema")
}

fn genesis_id(conv: Id, body: &[u8]) -> Id {
    let mut h = Sha256::new();
    h.update(b"msv/shared-object/id/v1");
    h.update(conv);
    h.update(body);
    h.finalize()[..16].try_into().expect("16-byte slice")
}

fn transcript(conv: Id, object: Id, body: &[u8]) -> Vec<u8> {
    [CHANGE_MAGIC.as_slice(), &conv, &object, body].concat()
}

fn encode(op: &Operation) -> Result<Vec<u8>> {
    serde_json::to_vec(op).map_err(|_| invalid("could not encode operation"))
}

fn sign(conv: Id, object: Id, key: &AccountKey, body: &[u8]) -> Result<Vec<u8>> {
    if CHANGE_MAGIC.len() + SIGNATURE_BYTES + body.len() > MAX_CHANGE_BYTES {
        return Err(invalid("change too large"));
    }
    let signature = key.sign(CTX_CHANGE, &transcript(conv, object, body))?;
    Ok([CHANGE_MAGIC.as_slice(), &signature, body].concat())
}

fn framed_len(record: &Record) -> usize {
    4 + record.bytes.len()
}

fn append_record(bundle: &mut Vec<u8>, record: &Record) {
    bundle.extend_from_slice(&(record.bytes.len() as u32).to_be_bytes());
    bundle.extend_from_slice(&record.bytes);
}

fn parse_bundle(
    conv: Id,
    object: Id,
    bytes: &[u8],
    magic: &[u8; 4],
    limit: usize,
) -> Result<Vec<Record>> {
    if bytes.len() > limit || !bytes.starts_with(magic) {
        return Err(invalid("bad snapshot framing or size"));
    }
    let mut remaining = &bytes[magic.len()..];
    let mut out = Vec::new();
    let max_records = match magic {
        LOCAL_MAGIC => MAX_HISTORY_CHANGES + MAX_PENDING_CHANGES,
        REPAIR_MAGIC => MAX_REPAIR_CHANGES,
        _ => MAX_HISTORY_CHANGES,
    };
    if magic != LOCAL_MAGIC && remaining.is_empty() {
        return Err(invalid("empty shared object bundle"));
    }
    while !remaining.is_empty() {
        let (length, rest) = remaining
            .split_first_chunk::<4>()
            .ok_or_else(|| invalid("truncated record length"))?;
        let len = u32::from_be_bytes(*length) as usize;
        if len > rest.len() || out.len() >= max_records {
            return Err(invalid("truncated or too many records"));
        }
        let (record, rest) = rest.split_at(len);
        out.push(Record::parse(conv, object, record)?);
        remaining = rest;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use SharedObjectEdit::*;
    use SharedObjectView as View;

    const CONV: Id = [1; 16];
    const ALICE: Id = [2; 16];
    const BOB: Id = [3; 16];
    const ITEM: Id = [4; 16];

    fn key(who: Id) -> AccountKey {
        AccountKey::from_seed(&[who[0]; 32])
    }

    fn lookup(who: &Id) -> Result<Option<Vec<u8>>> {
        Ok([ALICE, BOB].contains(who).then(|| key(*who).public_key()))
    }

    fn apply(state: &mut SharedObject, who: Id, change: &[u8]) -> Result<bool> {
        state.apply_change(who, &key(who).public_key(), change)
    }

    fn edit(state: &mut SharedObject, who: Id, action: SharedObjectEdit) -> Vec<u8> {
        state.edit(who, &key(who), action).unwrap()
    }

    fn note(text: &str) -> (SharedObject, Vec<u8>) {
        SharedObject::create(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Note {
                title: "Note".into(),
                text: text.into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn repair_is_bounded_atomic_and_requires_current_origin_and_parents() {
        const SCOPE: [u8; 32] = [7; 32];
        let (initial, genesis) = note("hello");
        let mut sender = initial.clone();
        let mut receiver = initial;
        let aik = key(ALICE);
        let public = aik.public_key();
        let a = sender.edit_scoped(ALICE, &aik, splice(5, 0, "!"), Some(SCOPE)).unwrap();
        let b = sender.edit_scoped(ALICE, &aik, splice(6, 0, "?"), Some(SCOPE)).unwrap();
        let foreign = sender.edit_scoped(BOB, &key(BOB), splice(7, 0, "x"), Some(SCOPE)).unwrap();
        let old = sender.edit_scoped(ALICE, &aik, splice(8, 0, "y"), Some([6; 32])).unwrap();
        let ids = [&genesis, &a, &b, &foreign, &old].map(|change| SharedObject::change_id(change).unwrap());
        let (good, selected) = sender.repair_chunk(ALICE, SCOPE, ids);
        assert_eq!(selected, ids[1..3]);
        let frame = |changes: &[&[u8]]| {
            let mut bytes = REPAIR_MAGIC.to_vec();
            for change in changes {
                bytes.extend_from_slice(&(change.len() as u32).to_be_bytes());
                bytes.extend_from_slice(change);
            }
            bytes
        };
        let baseline = receiver.save().unwrap();
        let mut forged = b.clone();
        forged[CHANGE_MAGIC.len()] ^= 1;
        // Valid edit followed by a bad one must leave even the valid prefix unapplied.
        for invalid in [
            frame(&[&b]),
            frame(&[&b, &a]),
            frame(&[&a, &forged]),
            frame(&[&a, &foreign]),
            frame(&[&a, &old]),
            frame(&[&a, &genesis]),
            frame(&[&a, &a]),
            frame(&[a.as_slice(); MAX_REPAIR_CHANGES + 1]),
            vec![0; MAX_REPAIR_BYTES + 1],
        ] {
            assert!(receiver.apply_repair(ALICE, &public, SCOPE, &invalid).is_err());
            assert_eq!(receiver.save().unwrap(), baseline);
        }
        assert!(receiver.apply_repair(ALICE, &public, [8; 32], &good).is_err());
        assert!(receiver.apply_repair(ALICE, &key(BOB).public_key(), SCOPE, &good).is_err());
        assert!(receiver.apply_repair(ALICE, &public, SCOPE, &good).unwrap());
        assert!(!receiver.apply_repair(ALICE, &public, SCOPE, &good).unwrap());
        assert!(matches!(receiver.view().unwrap(), Some(View::Note { text, .. }) if text == "hello!?"));
    }

    #[test]
    fn live_changes_reject_wrong_scope_author_action_and_replay() {
        let (mut author, genesis) = SharedObject::create_scoped(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Note {
                title: "Note".into(),
                text: "hello".into(),
            },
            Some([1; 32]),
        )
        .unwrap();
        let mut receiver = SharedObject::empty(CONV, author.id());
        let aik = key(ALICE).public_key();
        assert!(
            receiver
                .apply_live(ALICE, &aik, [2; 32], true, &genesis)
                .is_err()
        );
        assert!(
            receiver
                .apply_live(BOB, &aik, [1; 32], true, &genesis)
                .is_err()
        );
        assert!(
            receiver
                .apply_live(ALICE, &aik, [1; 32], false, &genesis)
                .is_err()
        );
        let edit = author
            .edit_scoped(ALICE, &key(ALICE), splice(5, 0, "!"), Some([2; 32]))
            .unwrap();
        assert!(
            receiver
                .apply_live(ALICE, &aik, [2; 32], false, &edit)
                .is_err()
        );
        assert_eq!(receiver.view().unwrap(), None);
        assert!(
            receiver
                .apply_live(ALICE, &aik, [1; 32], true, &genesis)
                .unwrap()
        );
        assert!(
            !receiver
                .apply_live(ALICE, &aik, [1; 32], true, &genesis)
                .unwrap()
        );
        assert!(
            receiver
                .apply_live(ALICE, &aik, [2; 32], false, &edit)
                .unwrap()
        );
        assert!(
            !receiver
                .apply_live(ALICE, &aik, [2; 32], false, &edit)
                .unwrap()
        );
        assert_eq!(receiver.view().unwrap(), author.view().unwrap());
        let mut other_group = SharedObject::empty([3; 16], author.id());
        assert!(
            other_group
                .apply_live(ALICE, &aik, [1; 32], true, &genesis)
                .is_err()
        );
    }

    fn poll(hide: bool) -> (SharedObject, Vec<u8>) {
        SharedObject::create(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Poll {
                question: "Lunch?".into(),
                options: vec!["Soup".into(), "Rice".into()],
                multiple: false,
                hide_results_until_close: hide,
            },
        )
        .unwrap()
    }

    fn splice(start: u32, delete: u32, insert: &str) -> SharedObjectEdit {
        NoteSplice {
            start,
            delete,
            insert: insert.into(),
        }
    }

    #[test]
    fn concurrent_note_splices_converge_with_unicode_and_merge_heads() {
        let (mut a, genesis) = note("🐈é!");
        let mut b = SharedObject::empty(CONV, a.id());
        assert!(apply(&mut b, ALICE, &genesis).unwrap());
        let first = edit(&mut a, ALICE, splice(1, 1, "ß"));
        let second = edit(&mut b, BOB, splice(2, 0, "中"));
        assert!(apply(&mut a, BOB, &second).unwrap());
        assert!(apply(&mut b, ALICE, &first).unwrap());
        let expected = Some(View::Note {
            title: "Note".into(),
            text: "🐈ß中!".into(),
        });
        assert_eq!(a.view().unwrap(), expected);
        assert_eq!(b.view().unwrap(), expected);
        assert!(!apply(&mut b, ALICE, &first).unwrap());
        let final_edit = edit(&mut b, BOB, splice(0, 1, ""));
        assert!(apply(&mut a, BOB, &final_edit).unwrap());
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }

    #[test]
    fn pending_survives_reload_and_snapshot_merges_without_losing_local_changes() {
        let (mut a, genesis) = note("ab");
        let mut b = SharedObject::empty(CONV, a.id());
        let first = edit(&mut a, ALICE, splice(0, 0, "A"));
        let second = edit(&mut a, ALICE, splice(1, 0, "B"));
        assert!(apply(&mut b, ALICE, &second).unwrap());
        assert_eq!(b.view().unwrap(), None);
        let mut b = SharedObject::load_local(CONV, a.id(), &b.save().unwrap()).unwrap();
        assert!(apply(&mut b, ALICE, &genesis).unwrap());
        let local = edit(&mut b, BOB, splice(2, 0, "C"));
        assert!(b.merge_snapshot(&a.snapshot().unwrap(), lookup).unwrap());
        assert!(apply(&mut a, BOB, &local).unwrap());
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert_eq!(
            b.view().unwrap(),
            Some(View::Note {
                title: "Note".into(),
                text: "ABabC".into()
            })
        );
        assert!(
            !b.merge_snapshot(&a.snapshot().unwrap(), |_| unreachable!())
                .unwrap()
        );
        assert!(!apply(&mut b, ALICE, &first).unwrap());
    }

    #[test]
    fn rejects_forgery_tampering_cross_object_and_untrusted_snapshot_without_mutation() {
        let (mut a, genesis) = note("hello");
        let change = edit(&mut a, ALICE, splice(0, 0, "good "));
        let mut b = SharedObject::empty(CONV, a.id());
        let mut c = SharedObject::empty([15; 16], a.id());
        assert!(apply(&mut c, ALICE, &genesis).is_err());
        assert!(apply(&mut c, ALICE, &change).is_err());
        let (mut other, _) = note("other object");
        assert!(apply(&mut other, ALICE, &change).is_err());
        assert_eq!(
            apply(&mut b, BOB, &change).unwrap_err().kind,
            ErrorKind::Forbidden
        );
        assert_eq!(
            b.apply_change(ALICE, &key(BOB).public_key(), &change)
                .unwrap_err()
                .kind,
            ErrorKind::Crypto
        );
        let mut corrupt = change.clone();
        corrupt[4] ^= 0x40;
        assert!(apply(&mut b, ALICE, &corrupt).is_err());
        let snapshot = a.snapshot().unwrap();
        let mut corrupt_snapshot = snapshot.clone();
        corrupt_snapshot[8 + genesis.len() + 4 + 4] ^= 1;
        assert!(b.merge_snapshot(&corrupt_snapshot, lookup).is_err());
        assert!(b.merge_snapshot(&snapshot, |_| Ok(None)).is_err());
        assert_eq!(b.save().unwrap(), LOCAL_MAGIC);
        assert!(b.merge_snapshot(&snapshot, lookup).unwrap());
        assert_eq!(b.view().unwrap(), a.view().unwrap());
        assert!(b.merge_snapshot(&corrupt_snapshot, lookup).is_err());
    }

    #[test]
    fn invalid_pending_edit_does_not_poison_its_parent() {
        let (a, genesis) = note("");
        let invalid = encode(&Operation {
            author: BOB,
            scope: None,
            parents: a.heads.iter().copied().collect(),
            action: Action::Edit(splice(5, 0, "x")),
        })
        .unwrap();
        let invalid = sign(CONV, a.id(), &key(BOB), &invalid).unwrap();
        let mut b = SharedObject::empty(CONV, a.id());
        assert!(apply(&mut b, BOB, &invalid).unwrap());
        assert!(apply(&mut b, ALICE, &genesis).unwrap());
        assert!(b.pending.is_empty());
        assert!(apply(&mut b, BOB, &invalid).is_err());
        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }

    #[test]
    fn checklist_independent_updates_merge_and_reminder_is_typed() {
        let item = ChecklistItem {
            id: ITEM,
            text: "Milk".into(),
            checked: false,
            assignee_id: None,
            due_at_ms: None,
        };
        let (mut a, _) = SharedObject::create(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Checklist {
                title: "Shopping".into(),
                items: vec![item.clone()],
            },
        )
        .unwrap();
        let mut b = a.clone();
        let ta = edit(
            &mut a,
            ALICE,
            ChecklistUpdate {
                id: ITEM,
                text: None,
                checked: Some(true),
                assignee_id: Some(BOB),
                clear_assignee: false,
                due_at_ms: None,
                clear_due: false,
            },
        );
        let tb = edit(
            &mut b,
            BOB,
            ChecklistUpdate {
                id: ITEM,
                text: Some("Bread".into()),
                checked: None,
                assignee_id: None,
                clear_assignee: false,
                due_at_ms: Some(42),
                clear_due: false,
            },
        );
        assert!(apply(&mut a, BOB, &tb).unwrap());
        assert!(apply(&mut b, ALICE, &ta).unwrap());
        let bread = ChecklistItem {
            id: ITEM,
            text: "Bread".into(),
            checked: true,
            assignee_id: Some(BOB),
            due_at_ms: Some(42),
        };
        let expected = |item| {
            Some(View::Checklist {
                title: "Shopping".into(),
                items: vec![item],
            })
        };
        assert_eq!(a.view().unwrap(), expected(bread.clone()));
        assert_eq!(a.view().unwrap(), b.view().unwrap());

        let clear_assignee = edit(
            &mut a,
            ALICE,
            ChecklistUpdate {
                id: ITEM,
                text: None,
                checked: None,
                assignee_id: None,
                clear_assignee: true,
                due_at_ms: None,
                clear_due: false,
            },
        );
        let clear_due = edit(
            &mut b,
            BOB,
            ChecklistUpdate {
                id: ITEM,
                text: None,
                checked: None,
                assignee_id: None,
                clear_assignee: false,
                due_at_ms: None,
                clear_due: true,
            },
        );
        assert_eq!(
            a.view().unwrap(),
            expected(ChecklistItem {
                assignee_id: None,
                ..bread.clone()
            })
        );
        assert_eq!(
            b.view().unwrap(),
            expected(ChecklistItem {
                due_at_ms: None,
                ..bread.clone()
            })
        );
        assert!(apply(&mut a, BOB, &clear_due).unwrap());
        assert!(apply(&mut b, ALICE, &clear_assignee).unwrap());
        assert_eq!(
            a.view().unwrap(),
            expected(ChecklistItem {
                assignee_id: None,
                due_at_ms: None,
                ..bread
            })
        );
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert!(a.edit(ALICE, &key(ALICE), ChecklistAdd { item }).is_err());
        edit(&mut a, ALICE, ChecklistRemove { id: ITEM });
        assert_eq!(
            a.view().unwrap(),
            Some(View::Checklist {
                title: "Shopping".into(),
                items: vec![]
            })
        );

        let (mut r, _) = SharedObject::create(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Reminder {
                title: "Water plants".into(),
                details: "Kitchen".into(),
                due_at_ms: 42,
            },
        )
        .unwrap();
        let before = r.save().unwrap();
        assert!(
            r.edit(
                ALICE,
                &key(ALICE),
                ReminderUpdate {
                    details: None,
                    due_at_ms: Some(-1),
                    completed: None
                }
            )
            .is_err()
        );
        assert!(
            r.edit(ALICE, &key(ALICE), Vote { choices: vec![0] })
                .is_err()
        );
        assert_eq!(r.save().unwrap(), before);
        edit(
            &mut r,
            BOB,
            ReminderUpdate {
                details: Some("All plants".into()),
                due_at_ms: None,
                completed: Some(true),
            },
        );
        assert_eq!(
            r.view().unwrap(),
            Some(View::Reminder {
                title: "Water plants".into(),
                details: "All plants".into(),
                due_at_ms: 42,
                completed: true,
            })
        );
    }

    #[test]
    fn checklist_metadata_roundtrips_with_legacy_signed_operations() {
        use serde_json::json;

        let legacy_item = json!({ "id": ITEM, "text": "Milk", "checked": false });
        let legacy_init = json!({ "checklist": { "title": "Shopping", "items": [legacy_item] } });
        let legacy_create = json!({
            "author": ALICE,
            "parents": [],
            "action": { "create": { "nonce": ITEM, "init": legacy_init } },
        });
        let body = serde_json::to_vec(&legacy_create).unwrap();
        let object_id = genesis_id(CONV, &body);
        let genesis = sign(CONV, object_id, &key(ALICE), &body).unwrap();
        let mut a = SharedObject::empty(CONV, object_id);
        assert!(apply(&mut a, ALICE, &genesis).unwrap());
        let initial_item = ChecklistItem {
            id: ITEM,
            text: "Milk".into(),
            checked: false,
            assignee_id: None,
            due_at_ms: None,
        };
        assert_eq!(serde_json::to_value(&initial_item).unwrap(), legacy_item);
        assert_eq!(
            a.view().unwrap(),
            Some(View::Checklist {
                title: "Shopping".into(),
                items: vec![initial_item.clone()]
            })
        );

        let mut added = ChecklistItem {
            id: [5; 16],
            text: "Bread".into(),
            checked: false,
            assignee_id: Some(BOB),
            due_at_ms: Some(MAX_DUE_AT_MS),
        };
        let added_change = edit(
            &mut a,
            ALICE,
            ChecklistAdd {
                item: added.clone(),
            },
        );
        let legacy_edit =
            json!({ "checklist_update": { "id": added.id, "text": null, "checked": true } });
        let decoded: SharedObjectEdit = serde_json::from_value(legacy_edit.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), legacy_edit);
        let body = serde_json::to_vec(&json!({
            "author": BOB,
            "parents": a.heads.iter().copied().collect::<Vec<_>>(),
            "action": { "edit": legacy_edit },
        }))
        .unwrap();
        let check = sign(CONV, object_id, &key(BOB), &body).unwrap();
        assert!(apply(&mut a, BOB, &check).unwrap());
        added.checked = true;
        let expected = Some(View::Checklist {
            title: "Shopping".into(),
            items: vec![initial_item, added],
        });
        assert_eq!(a.view().unwrap(), expected);

        let mut remote = SharedObject::empty(CONV, object_id);
        assert!(apply(&mut remote, BOB, &check).unwrap());
        assert!(apply(&mut remote, ALICE, &added_change).unwrap());
        assert!(apply(&mut remote, ALICE, &genesis).unwrap());
        assert_eq!(remote.view().unwrap(), expected);
        let local = SharedObject::load_local(CONV, object_id, &a.save().unwrap()).unwrap();
        assert_eq!(local.view().unwrap(), expected);
        let mut restored = SharedObject::empty(CONV, object_id);
        assert!(
            restored
                .merge_snapshot(&a.snapshot().unwrap(), lookup)
                .unwrap()
        );
        assert_eq!(restored.view().unwrap(), expected);
    }

    #[test]
    fn checklist_rejects_invalid_metadata_ids_dates_and_patches() {
        use serde_json::json;

        let item = ChecklistItem {
            id: ITEM,
            text: "Milk".into(),
            checked: false,
            assignee_id: Some(ALICE),
            due_at_ms: Some(1),
        };
        let init = |item| SharedObjectInit::Checklist {
            title: "Shopping".into(),
            items: vec![item],
        };
        let (mut a, _) =
            SharedObject::create(CONV, ALICE, &key(ALICE), init(item.clone())).unwrap();
        let before = a.save().unwrap();
        assert_eq!(
            a.view().unwrap(),
            Some(View::Checklist {
                title: "Shopping".into(),
                items: vec![item.clone()]
            })
        );
        let item = ChecklistItem {
            id: [5; 16],
            ..item
        };
        for invalid_item in [
            ChecklistItem {
                id: [0; 16],
                ..item.clone()
            },
            ChecklistItem {
                assignee_id: Some([0; 16]),
                ..item.clone()
            },
            ChecklistItem {
                due_at_ms: Some(0),
                ..item.clone()
            },
            ChecklistItem {
                due_at_ms: Some(MAX_DUE_AT_MS + 1),
                ..item.clone()
            },
        ] {
            assert!(
                SharedObject::create(CONV, ALICE, &key(ALICE), init(invalid_item.clone())).is_err()
            );
            assert!(
                a.edit(ALICE, &key(ALICE), ChecklistAdd { item: invalid_item })
                    .is_err()
            );
        }
        let zero_id: Id = [0; 16];
        for invalid_patch in [
            json!({ "id": ITEM }),
            json!({ "id": zero_id, "clear_assignee": true }),
            json!({ "id": ITEM, "assignee_id": zero_id }),
            json!({ "id": ITEM, "due_at_ms": -1 }),
            json!({ "id": ITEM, "due_at_ms": MAX_DUE_AT_MS + 1 }),
            json!({ "id": ITEM, "assignee_id": BOB, "clear_assignee": true }),
            json!({ "id": ITEM, "due_at_ms": 42, "clear_due": true }),
        ] {
            let edit =
                serde_json::from_value(json!({ "checklist_update": invalid_patch })).unwrap();
            assert_eq!(
                a.edit(ALICE, &key(ALICE), edit).unwrap_err().kind,
                ErrorKind::InvalidInput
            );
        }
        assert!(
            serde_json::from_value::<SharedObjectEdit>(json!({
                "checklist_update": { "id": ITEM, "assignee_id": [1, 2, 3] },
            }))
            .is_err()
        );
        assert_eq!(a.save().unwrap(), before);
    }

    #[test]
    fn polls_attribute_unique_ballots_and_hide_until_author_closes() {
        let (mut a, _) = poll(true);
        assert!(a.edit(BOB, &key(BOB), ClosePoll).is_err());
        for choices in [vec![0, 0], vec![0, 1], vec![2]] {
            assert!(a.edit(BOB, &key(BOB), Vote { choices }).is_err());
        }
        edit(&mut a, ALICE, Vote { choices: vec![0] });
        edit(&mut a, BOB, Vote { choices: vec![0] });
        edit(&mut a, BOB, Vote { choices: vec![1] });
        assert!(matches!(
            a.view().unwrap(),
            Some(View::Poll {
                closed: false,
                ballots: None,
                ..
            })
        ));
        let mut b = a.clone();
        let fork_vote = edit(&mut b, BOB, Vote { choices: vec![] });
        let close = edit(&mut a, ALICE, ClosePoll);
        assert!(apply(&mut a, BOB, &fork_vote).unwrap());
        assert!(apply(&mut b, ALICE, &close).unwrap());
        let Some(View::Poll {
            closed: true,
            ballots: Some(ballots),
            ..
        }) = a.view().unwrap()
        else {
            panic!("closed poll")
        };
        assert_eq!(
            ballots,
            vec![
                PollBallot {
                    author: ALICE,
                    choices: vec![0]
                },
                PollBallot {
                    author: BOB,
                    choices: vec![1]
                }
            ]
        );
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert!(a.edit(BOB, &key(BOB), Vote { choices: vec![0] }).is_err());
        let mut restored = SharedObject::empty(CONV, a.id());
        assert!(
            restored
                .merge_snapshot(&a.snapshot().unwrap(), lookup)
                .unwrap()
        );
        assert_eq!(restored.view().unwrap(), a.view().unwrap());
    }

    #[test]
    fn poll_retract_and_concurrent_same_account_ballots_converge() {
        let (mut a, _) = poll(false);
        let mut b = a.clone();
        let va = edit(&mut a, BOB, Vote { choices: vec![0] });
        let vb = edit(&mut b, BOB, Vote { choices: vec![1] });
        assert!(apply(&mut a, BOB, &vb).unwrap());
        assert!(apply(&mut b, BOB, &va).unwrap());
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert!(
            matches!(a.view().unwrap(), Some(View::Poll { ballots: Some(ref ballots), .. }) if ballots.len() == 1 && ballots[0].author == BOB)
        );
        edit(&mut a, BOB, Vote { choices: vec![] });
        assert!(
            matches!(a.view().unwrap(), Some(View::Poll { ballots: Some(ref ballots), .. }) if ballots.is_empty())
        );
    }

    #[test]
    fn validation_and_wire_size_caps() {
        assert!(
            SharedObject::create(
                CONV,
                ALICE,
                &key(ALICE),
                SharedObjectInit::Poll {
                    question: "Q".into(),
                    options: vec!["A".into(), "A ".into()],
                    multiple: true,
                    hide_results_until_close: false,
                }
            )
            .is_err()
        );
        assert!(
            SharedObject::create(
                CONV,
                ALICE,
                &key(ALICE),
                SharedObjectInit::Note {
                    title: " ".into(),
                    text: String::new(),
                }
            )
            .is_err()
        );
        let (mut a, _) = note(&"é".repeat(MAX_NOTE_BYTES / 2));
        let before = a.save().unwrap();
        assert!(a.edit(ALICE, &key(ALICE), splice(0, 0, "x")).is_err());
        assert!(
            a.edit(ALICE, &key(ALICE), splice(u32::MAX, 1, "x"))
                .is_err()
        );
        assert!(
            a.edit(ALICE, &key(ALICE), splice(0, u32::MAX, "x"))
                .is_err()
        );
        assert!(apply(&mut a, ALICE, &vec![0; MAX_CHANGE_BYTES + 1]).is_err());
        assert!(
            a.merge_snapshot(&vec![0; MAX_SNAPSHOT_BYTES + 1], lookup)
                .is_err()
        );
        assert_eq!(a.save().unwrap(), before);
    }

    #[test]
    fn incomplete_history_cannot_consume_the_creation_budget() {
        let (a, genesis) = note("");
        let mut b = SharedObject::empty(CONV, a.id());
        for i in 0..=MAX_PENDING_CHANGES {
            let bytes = sign(
                CONV,
                a.id(),
                &key(BOB),
                &encode(&Operation {
                    author: BOB,
                    scope: None,
                    parents: vec![[0xaa; 32]],
                    action: Action::Edit(splice(0, 0, &i.to_string())),
                })
                .unwrap(),
            )
            .unwrap();
            if i < MAX_PENDING_CHANGES {
                assert!(apply(&mut b, BOB, &bytes).unwrap());
            } else {
                assert!(apply(&mut b, BOB, &bytes).is_err());
            }
        }
        assert_eq!(b.pending.len(), MAX_PENDING_CHANGES);
        assert!(apply(&mut b, ALICE, &genesis).unwrap());
        let reloaded = SharedObject::load_local(CONV, a.id(), &b.save().unwrap()).unwrap();
        assert_eq!(reloaded.view().unwrap(), a.view().unwrap());
        assert_eq!(reloaded.pending.len(), MAX_PENDING_CHANGES);
    }

    #[test]
    fn chunked_snapshots_fit_padding_budget_and_reassemble_out_of_order() {
        let (mut a, _) = SharedObject::create(
            CONV,
            ALICE,
            &key(ALICE),
            SharedObjectInit::Reminder {
                title: "Next".into(),
                details: String::new(),
                due_at_ms: 1,
            },
        )
        .unwrap();
        // JSON escape expansion makes the history large without creating a huge CRDT text.
        for i in 0..8 {
            edit(
                &mut a,
                ALICE,
                ReminderUpdate {
                    details: Some("\x01".repeat(MAX_REMINDER_DETAILS_BYTES)),
                    due_at_ms: Some(i + 1),
                    completed: None,
                },
            );
        }
        assert!(a.snapshot().is_err());
        let chunks = a.snapshot_chunks().unwrap();
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.len() <= MAX_SNAPSHOT_BYTES));
        let mut b = SharedObject::empty(CONV, a.id());
        for chunk in chunks.iter().rev() {
            assert!(b.merge_snapshot(chunk, lookup).unwrap());
        }
        assert_eq!(a.view().unwrap(), b.view().unwrap());
        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }
}
