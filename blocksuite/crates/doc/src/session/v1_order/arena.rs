use std::num::NonZeroU64;

use std::collections::HashSet;

use y_octo::{Any, CrdtReader, Id, JwstCodecError, JwstCodecResult, RawDecoder, StateVector};

use super::{ScannedUpdate, V1Order, scan_for_remote_apply};

pub(super) const WIDE_LEN: u32 = u32::MAX;

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum CompactEntry {
    Root { root: ArenaRange, key: ArenaRange },
    Item { id: Id, key: NonZeroU64 },
}

impl CompactEntry {
    #[inline(always)]
    pub(super) fn root(root: ArenaRange, key: ArenaRange) -> Self {
        Self::Root { root, key }
    }

    #[inline(always)]
    pub(super) fn item(id: Id, key: ArenaRange) -> Self {
        // Zero marks the root variant. An empty key can use any start.
        let packed = (u64::from(key.len) << 32) | u64::from(key.start);
        Self::Item {
            id,
            key: NonZeroU64::new(packed).unwrap_or(NonZeroU64::MIN),
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn copy_to(self, source: &Arena, target: &mut Arena) -> Option<Self> {
        match self {
            Self::Root { root, key } => {
                let (root, key) = target.copy_root(source.get(root)?, source.get(key)?)?;
                Some(Self::root(root, key))
            }
            Self::Item { id, key } => Some(Self::item(
                id,
                target.copy(source.get(ArenaRange::unpack(key))?)?,
            )),
        }
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) struct ArenaRange {
    start: u32,
    len: u32,
}

impl ArenaRange {
    pub(super) fn unpack(key: NonZeroU64) -> Self {
        Self {
            start: key.get() as u32,
            len: (key.get() >> 32) as u32,
        }
    }
}

#[cfg_attr(not(test), derive(Default))]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) struct Arena {
    pub(super) text: String,
    wide: Vec<(usize, usize)>,
    #[cfg(test)]
    pub(super) inline_limit: usize,
}

#[cfg(test)]
impl Default for Arena {
    fn default() -> Self {
        Self {
            text: String::new(),
            wide: Vec::new(),
            inline_limit: WIDE_LEN as usize - 1,
        }
    }
}

impl Arena {
    pub(super) fn push_scan(&mut self, value: &str) -> ArenaRange {
        debug_assert!(self.text.len() + value.len() < WIDE_LEN as usize);
        let start = self.text.len() as u32;
        let len = value.len() as u32;
        self.text.push_str(value);
        ArenaRange { start, len }
    }

    fn copy(&mut self, value: &str) -> Option<ArenaRange> {
        self.text.try_reserve(value.len()).ok()?;
        self.append_copy(value)
    }

    fn copy_root(&mut self, root: &str, key: &str) -> Option<(ArenaRange, ArenaRange)> {
        self.text
            .try_reserve(root.len().checked_add(key.len())?)
            .ok()?;
        let start = self.text.len();
        let wide_len = self.wide.len();
        let root = self.append_copy(root)?;
        if let Some(key) = self.append_copy(key) {
            return Some((root, key));
        }
        self.text.truncate(start);
        self.wide.truncate(wide_len);
        None
    }

    fn append_copy(&mut self, value: &str) -> Option<ArenaRange> {
        #[cfg(not(test))]
        let inline_limit = WIDE_LEN as usize - 1;
        #[cfg(test)]
        let inline_limit = self.inline_limit;
        let start = self.text.len();
        let len = value.len();
        let range = if len == 0 {
            ArenaRange { start: 0, len: 0 }
        } else if start + len <= inline_limit {
            ArenaRange {
                start: start as u32,
                len: len as u32,
            }
        } else {
            self.push_wide(start, len)?
        };
        self.text.push_str(value);
        Some(range)
    }

    #[cold]
    #[inline(never)]
    fn push_wide(&mut self, start: usize, len: usize) -> Option<ArenaRange> {
        let index = u32::try_from(self.wide.len()).ok()?;
        if index == WIDE_LEN {
            return None;
        }
        self.wide.try_reserve(1).ok()?;
        self.wide.push((start, len));
        Some(ArenaRange {
            start: index,
            len: WIDE_LEN,
        })
    }

    pub(super) fn get(&self, range: ArenaRange) -> Option<&str> {
        if range.len == 0 {
            return Some("");
        }
        if range.len == WIDE_LEN {
            return self.get_wide(range.start as usize);
        }
        let start = range.start as usize;
        self.text.get(start..start + range.len as usize)
    }

    #[cold]
    #[inline(never)]
    fn get_wide(&self, index: usize) -> Option<&str> {
        let &(start, len) = self.wide.get(index)?;
        self.text.get(start..start + len)
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.wide.clear();
        if self.wide.capacity() > 4096 {
            self.wide.shrink_to(0);
        }
        if self.text.capacity() > 4096 {
            self.text.shrink_to(0);
        }
    }
}

pub(super) struct WireItem<'a> {
    pub(super) info: u8,
    pub(super) origin: Option<Id>,
    pub(super) right_origin: Option<Id>,
    pub(super) parent_id: Option<Id>,
    pub(super) root: Option<&'a str>,
    pub(super) key: Option<&'a str>,
    pub(super) len: u64,
    pub(super) is_map: bool,
    flavour_text: Option<&'a [u8]>,
    inherited_flavour_hit: bool,
}

impl<'a> WireItem<'a> {
    #[inline]
    pub(super) fn read<const VALIDATE: bool>(
        reader: &mut RawDecoder<'a>,
        track_flavour: bool,
    ) -> JwstCodecResult<Self> {
        let info = reader.read_info()?;
        let tag = info & 0x1f;
        let mut item = Self {
            info,
            origin: None,
            right_origin: None,
            parent_id: None,
            root: None,
            key: None,
            len: 0,
            is_map: false,
            flavour_text: None,
            inherited_flavour_hit: false,
        };
        if matches!(tag, 0 | 10) {
            item.len = reader.read_var_u64()?;
            return Ok(item);
        }
        if info & 0x80 != 0 {
            item.origin = Some(reader.read_item_id()?);
        }
        if info & 0x40 != 0 {
            item.right_origin = Some(reader.read_item_id()?);
        }
        if info & 0xc0 == 0 {
            let keyed = info & 0x20 != 0;
            if reader.read_var_u64()? == 1 {
                let bytes = read_buffer(reader)?;
                if keyed || VALIDATE {
                    let root = validate_key(bytes)?;
                    if keyed {
                        item.root = Some(root);
                    }
                }
            } else {
                item.parent_id = Some(reader.read_item_id()?);
            }
            if keyed {
                item.key = Some(validate_key(read_buffer(reader)?)?);
            }
        }
        if VALIDATE && tag == 8 {
            item.len = reader.read_var_u64()?;
            let capture = track_flavour && item.key == Some("sys:flavour") && item.len == 1;
            let inherited = track_flavour && info & 0xc0 != 0;
            for _ in 0..item.len {
                let raw_tag = reader.read_u8()?;
                if raw_tag == 119 {
                    let bytes = read_buffer(reader)?;
                    validate_key(bytes)?;
                    if inherited
                        && matches!(bytes.len(), 12 | 14)
                        && matches!(bytes, b"affine:frame" | b"affine:surface")
                    {
                        item.inherited_flavour_hit = true;
                    }
                    if capture {
                        item.flavour_text = Some(bytes);
                    }
                } else {
                    skip_any::<true>(reader, raw_tag)?;
                }
            }
        } else if VALIDATE && tag == 4 {
            let bytes = read_buffer(reader)?;
            item.len = text_len(bytes)?;
            if track_flavour && info & 0xc0 != 0 {
                item.flavour_text = Some(bytes);
            }
        } else {
            (item.len, item.is_map) = skip_content::<VALIDATE>(reader, tag)?;
        }
        Ok(item)
    }
}

fn validate_key(bytes: &[u8]) -> JwstCodecResult<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid("Invalid V1 map key"))
}

pub(super) fn invalid(message: &str) -> JwstCodecError {
    JwstCodecError::IncompleteDocument(message.into())
}

fn read_buffer<'a>(reader: &mut RawDecoder<'a>) -> JwstCodecResult<&'a [u8]> {
    let len = usize::try_from(reader.read_var_u64()?).map_err(|_| invalid("V1 buffer too long"))?;
    let (bytes, tail) = reader
        .clone()
        .drain()
        .split_at_checked(len)
        .ok_or_else(|| invalid("Truncated V1 buffer"))?;
    *reader = RawDecoder::new(tail);
    Ok(bytes)
}

fn skip_content<const VALIDATE: bool>(
    reader: &mut RawDecoder<'_>,
    tag: u8,
) -> JwstCodecResult<(u64, bool)> {
    let len = match tag {
        1 => reader.read_var_u64()?,
        2 | 8 => {
            let len = reader.read_var_u64()?;
            for _ in 0..len {
                if tag == 2 {
                    let bytes = read_buffer(reader)?;
                    if VALIDATE {
                        validate_key(bytes)?;
                    }
                } else {
                    let tag = reader.read_u8()?;
                    skip_any::<VALIDATE>(reader, tag)?;
                }
            }
            len
        }
        3 | 5 | 6 | 9 => {
            let bytes = read_buffer(reader)?;
            if VALIDATE && tag != 3 {
                validate_key(bytes)?;
            }
            let json = match tag {
                5 => Some(bytes),
                6 => Some(read_buffer(reader)?),
                9 => {
                    let tag = reader.read_u8()?;
                    skip_any::<VALIDATE>(reader, tag)?;
                    None
                }
                _ => None,
            };
            if VALIDATE && let Some(json) = json {
                serde_json::from_slice::<Any>(json)
                    .map_err(|_| JwstCodecError::DamagedDocumentJson)?;
            }
            1
        }
        4 => text_len(read_buffer(reader)?)?,
        7 => {
            let kind = reader.read_var_u64()?;
            if VALIDATE && kind > 6 {
                return Err(invalid("Invalid V1 type kind"));
            }
            if matches!(kind, 3 | 5) {
                let bytes = read_buffer(reader)?;
                if VALIDATE {
                    validate_key(bytes)?;
                }
            }
            return Ok((1, kind == 1));
        }
        _ => return Err(invalid("Invalid V1 content tag")),
    };
    Ok((len, false))
}

fn text_len(bytes: &[u8]) -> JwstCodecResult<u64> {
    if bytes.is_ascii() {
        return Ok(bytes.len() as u64);
    }
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| invalid("Invalid V1 text"))?
        .encode_utf16()
        .count() as u64)
}

#[inline]
fn skip_any<const VALIDATE: bool>(reader: &mut RawDecoder<'_>, tag: u8) -> JwstCodecResult<()> {
    match tag {
        127 | 126 | 121 | 120 => {}
        125 => {
            reader.read_var_i32()?;
        }
        124 => {
            reader.read_f32_be()?;
        }
        123 => {
            reader.read_f64_be()?;
        }
        122 => {
            reader.read_i64_be()?;
        }
        119 | 116 => {
            let bytes = read_buffer(reader)?;
            if VALIDATE && tag == 119 {
                validate_key(bytes)?;
            }
        }
        118 | 117 => return skip_any_container::<VALIDATE>(reader, tag == 118),
        _ => return Err(invalid("Invalid V1 Any tag")),
    }
    Ok(())
}

#[cold]
fn skip_any_container<const VALIDATE: bool>(
    reader: &mut RawDecoder<'_>,
    object: bool,
) -> JwstCodecResult<()> {
    let mut open = [(0, false); Any::DEFAULT_MAX_DEPTH];
    open[0] = (reader.read_var_u64()?, object);
    let mut depth = 1;
    while depth > 0 {
        let (remaining, object) = &mut open[depth - 1];
        if *remaining == 0 {
            depth -= 1;
            continue;
        }
        *remaining -= 1;
        if *object {
            let bytes = read_buffer(reader)?;
            if VALIDATE {
                validate_key(bytes)?;
            }
        }
        let tag = reader.read_u8()?;
        if matches!(tag, 118 | 117) {
            let count = reader.read_var_u64()?;
            if count != 0 {
                let slot = open
                    .get_mut(depth)
                    .ok_or_else(|| invalid("V1 Any depth exceeds limit"))?;
                *slot = (count, tag == 118);
                depth += 1;
            }
        } else {
            skip_any::<VALIDATE>(reader, tag)?;
        }
    }
    Ok(())
}

enum RemoteHeaders {
    NoOrderData,
    Staged(StagedSingleClientBatch),
    Scanned(ScannedUpdate),
}

pub(in crate::session) struct RemoteOrderScan<'a> {
    bytes: &'a [u8],
    has_pending: bool,
    headers: RemoteHeaders,
}

impl<'a> RemoteOrderScan<'a> {
    pub(in crate::session) fn scan(
        bytes: &'a [u8],
        order: &V1Order,
        track_flavour: bool,
    ) -> JwstCodecResult<Self> {
        let has_pending = order.has_pending();
        let staged = if has_pending || !order.missing.is_empty() {
            None
        } else {
            scan_for_remote_apply_fast(bytes, track_flavour).unwrap_or(None)
        };
        let headers = if let Some(staged) = staged {
            if staged.seq_count == 0 {
                RemoteHeaders::NoOrderData
            } else {
                RemoteHeaders::Staged(staged)
            }
        } else {
            let scanned = scan_for_remote_apply(bytes, has_pending)?;
            scanned.map_or(RemoteHeaders::NoOrderData, RemoteHeaders::Scanned)
        };
        Ok(Self {
            bytes,
            has_pending,
            headers,
        })
    }

    pub(in crate::session) fn prepare(
        &mut self,
        read_state: impl FnOnce() -> JwstCodecResult<StateVector>,
    ) -> JwstCodecResult<Option<StateVector>> {
        if matches!(self.headers, RemoteHeaders::NoOrderData) {
            return Ok(None);
        }
        let pre = read_state()?;
        if let RemoteHeaders::Staged(batch) = &mut self.headers {
            if !batch.matches_pre_state(&pre) {
                self.headers = scan_for_remote_apply(self.bytes, self.has_pending)?
                    .map_or(RemoteHeaders::NoOrderData, RemoteHeaders::Scanned);
            } else if !pre.is_empty() {
                batch.flavour_parents = None;
            }
        }
        Ok(Some(pre))
    }

    pub(in crate::session) fn publish(
        self,
        order: &mut V1Order,
        pre_state: StateVector,
        post_state: &StateVector,
        success: bool,
        has_commits: bool,
    ) -> bool {
        if !success && !has_commits && post_state == &pre_state {
            return false;
        }
        let headers = match self.headers {
            RemoteHeaders::Staged(batch) => {
                if success
                    && batch.matches_post_state(&pre_state, post_state)
                    && batch.publish(order)
                {
                    return true;
                }
                // The preflight already validated this frame.
                scan_for_remote_apply(self.bytes, self.has_pending)
                    .ok()
                    .flatten()
            }
            RemoteHeaders::NoOrderData => None,
            RemoteHeaders::Scanned(headers) => Some(headers),
        };
        if let Some(headers) = headers {
            order.ingest_remote_v1(headers, pre_state, post_state);
            return true;
        }
        false
    }
}

#[derive(Default)]
struct NestedMapClocks {
    inline: [u64; 8],
    len: usize,
    overflow: HashSet<u64>,
}

impl NestedMapClocks {
    fn push(&mut self, clock: u64) {
        if let Some(slot) = self.inline.get_mut(self.len) {
            *slot = clock;
            self.len += 1;
        } else {
            self.overflow.insert(clock);
        }
    }

    fn contains(&self, clock: u64) -> bool {
        self.inline[..self.len].contains(&clock) || self.overflow.contains(&clock)
    }
}

struct StagedSingleClientBatch {
    client: u64,
    start: u64,
    end: u64,
    foreign_deps: [(u64, u64); 4],
    foreign_count: usize,
    seq_count: u64,
    arena: Arena,
    entries: Vec<(CompactEntry, u64)>,
    map_seq: Vec<(u64, u64)>,
    flavour_parents: Option<Vec<Id>>,
}

impl StagedSingleClientBatch {
    #[inline]
    fn record_foreign_dep(&mut self, dep: Id) -> bool {
        if let Some((_, clock)) = self.foreign_deps[..self.foreign_count]
            .iter_mut()
            .find(|(client, _)| *client == dep.client)
        {
            *clock = (*clock).max(dep.clock);
        } else if let Some(slot) = self.foreign_deps.get_mut(self.foreign_count) {
            *slot = (dep.client, dep.clock);
            self.foreign_count += 1;
        } else {
            return false;
        }
        true
    }

    fn matches_pre_state(&self, pre: &StateVector) -> bool {
        self.start == pre.get(&self.client)
            && self.foreign_deps[..self.foreign_count]
                .iter()
                .all(|(client, clock)| *clock < pre.get(client))
    }

    fn matches_post_state(&self, pre: &StateVector, post: &StateVector) -> bool {
        post.get(&self.client) == self.end
            && post.len() == pre.len() + usize::from(!pre.contains_key(&self.client))
            && pre.iter().all(|(client, clock)| {
                *client == self.client || post.contains_key(client) && post.get(client) == *clock
            })
    }

    fn publish(mut self, order: &mut V1Order) -> bool {
        let base = order.next_seq;
        let Some(next_seq) = base.checked_add(self.seq_count) else {
            return false;
        };
        if !order.map_seq.is_empty()
            && self
                .map_seq
                .iter()
                .any(|&(clock, _)| order.map_seq.contains_key(&Id::new(self.client, clock)))
        {
            return false;
        }
        if order.map_seq.try_reserve(self.map_seq.len()).is_err() {
            return false;
        }
        order.clear_batch();
        order.map_seq.extend(
            self.map_seq
                .into_iter()
                .map(|(clock, seq)| (Id::new(self.client, clock), base + seq)),
        );
        for (_, seq) in &mut self.entries {
            *seq += base;
        }
        order.batch_entries = self.entries;
        order.batch_arena = self.arena;
        order.next_seq = next_seq;
        order.flavour_parents = self.flavour_parents;
        true
    }
}

fn scan_for_remote_apply_fast(
    bytes: &[u8],
    track_flavour: bool,
) -> JwstCodecResult<Option<StagedSingleClientBatch>> {
    if (bytes.len() as u64) >= u64::from(WIDE_LEN) {
        return Err(invalid("V1 update exceeds limit"));
    }
    let mut reader = RawDecoder::new(bytes);
    if reader.read_var_u64()? != 1 {
        return Ok(None);
    }
    let count = reader.read_var_u64()?;
    let client = reader.read_var_u64()?;
    let start = reader.read_var_u64()?;
    if count == 0 {
        return Ok(None);
    }
    let mut batch = StagedSingleClientBatch {
        client,
        start,
        end: start,
        foreign_deps: [(0, 0); 4],
        foreign_count: 0,
        seq_count: 0,
        arena: Arena::default(),
        entries: Vec::new(),
        map_seq: Vec::new(),
        flavour_parents: track_flavour.then(Vec::new),
    };
    let mut nested_map_clocks = NestedMapClocks::default();
    let mut last_root = None;
    for _ in 0..count {
        let item = WireItem::read::<true>(&mut reader, batch.flavour_parents.is_some())?;
        let clock = batch.end;
        if item.len == 0
            || item.info & 0x1f == 10
            || [item.origin, item.right_origin, item.parent_id]
                .into_iter()
                .flatten()
                .any(|dep| {
                    if dep.client == client {
                        dep.clock >= clock
                    } else {
                        !batch.record_foreign_dep(dep)
                    }
                })
        {
            return Ok(None);
        }
        batch.end = clock
            .checked_add(item.len)
            .ok_or_else(|| invalid("V1 struct clock overflow"))?;

        if let Some(key) = item.key {
            let entry = if let Some(root) = item.root {
                let range = match last_root {
                    Some((name, range)) if name == root => range,
                    _ => {
                        let range = batch.arena.push_scan(root);
                        last_root = Some((root, range));
                        range
                    }
                };
                Some(CompactEntry::root(range, batch.arena.push_scan(key)))
            } else if let Some(pid) = item.parent_id
                && (pid.client != client
                    || pid.clock < start
                    || nested_map_clocks.contains(pid.clock))
            {
                Some(CompactEntry::item(pid, batch.arena.push_scan(key)))
            } else {
                None
            };
            if let Some(entry) = entry {
                batch.entries.push((entry, batch.seq_count));
            }
            batch.seq_count += 1;
        }
        if item.is_map {
            if item.root.is_none() {
                nested_map_clocks.push(clock);
            }
            batch.map_seq.push((clock, batch.seq_count));
            batch.seq_count += 1;
        }
        if let Some(parents) = &mut batch.flavour_parents
            && !record_flavour_parent(parents, &item)
        {
            batch.flavour_parents = None;
        }
    }
    for _ in 0..reader.read_var_u64()? {
        reader.read_var_u64()?;
        for _ in 0..reader.read_var_u64()? {
            let start = reader.read_var_u64()?;
            let len = reader.read_var_u64()?;
            start
                .checked_add(len)
                .ok_or_else(|| invalid("V1 delete clock overflow"))?;
        }
    }
    if !reader.drain().is_empty() {
        return Ok(None);
    }
    if let Some(parents) = &mut batch.flavour_parents {
        parents.sort_unstable_by_key(|id| (id.client, id.clock));
        parents.dedup();
    }
    Ok(Some(batch))
}

#[inline]
fn record_flavour_parent(parents: &mut Vec<Id>, item: &WireItem<'_>) -> bool {
    const FRAME: &[u8] = b"affine:frame";
    const SURFACE: &[u8] = b"affine:surface";
    let tag = item.info & 0x1f;
    if matches!(tag, 2 | 5) {
        return false;
    }
    if item.info & 0xc0 != 0 {
        return match tag {
            8 => !item.inherited_flavour_hit,
            4 => item.flavour_text.is_some_and(|text| {
                !text.windows(FRAME.len()).any(|window| window == FRAME)
                    && !text.windows(SURFACE.len()).any(|window| window == SURFACE)
            }),
            0 | 1 | 3 | 6 | 9 => true,
            _ => false,
        };
    }
    if item.key == Some("sys:flavour") {
        let (None, Some(parent), Some(text)) = (item.root, item.parent_id, item.flavour_text)
        else {
            return false;
        };
        if text == FRAME || text == SURFACE {
            parents.push(parent);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{DocResult, session::PageDocSession};
    use y_octo::{SessionTxOrigin, TypeIdentity};

    fn string(bytes: &mut Vec<u8>, value: &str) {
        bytes.push(u8::try_from(value.len()).unwrap());
        bytes.extend(value.as_bytes());
    }

    fn root(bytes: &mut Vec<u8>, name: &str, key: &str, tag: u8, body: &[u8]) {
        bytes.extend([0x20 | tag, 1]);
        string(bytes, name);
        string(bytes, key);
        bytes.extend(body);
    }

    fn property(bytes: &mut Vec<u8>, parent: u8, key: &str, tag: u8, body: &[u8]) {
        bytes.extend([0x20 | tag, 0, 1, parent]);
        string(bytes, key);
        bytes.extend(body);
    }

    fn any_string(value: &str) -> Vec<u8> {
        let mut bytes = vec![1, 119];
        string(&mut bytes, value);
        bytes
    }

    #[test]
    fn first_explicit_key_write_ranks_inherited_frame_and_group_maps() -> DocResult {
        use crate::session::v1_order::MapParent;

        for under_surface in [false, true] {
            let (mut bytes, parent, offset) = if under_surface {
                let mut bytes = vec![1, 6, 1, 0];
                root(&mut bytes, "blocks", "surface", 7, &[1]);
                property(&mut bytes, 0, "prop:elements", 7, &[1]);
                property(&mut bytes, 1, "value", 7, &[1]);
                (bytes, MapParent::Item(Id::new(1, 2)), 3)
            } else {
                (vec![1, 3, 1, 0], MapParent::Root("blocks".into()), 0)
            };
            if under_surface {
                property(&mut bytes, 2, "z", 8, &[1, 126]);
                property(&mut bytes, 2, "a", 7, &[1]);
            } else {
                root(&mut bytes, "blocks", "z", 8, &[1, 126]);
                root(&mut bytes, "blocks", "a", 7, &[1]);
            }
            bytes.extend([0x87, 1, offset, 1, 0]);

            let mut page = PageDocSession::new("order", 2)?;
            let pre = StateVector::default();
            let staged = scan_for_remote_apply_fast(&bytes, true)?.unwrap();
            assert_eq!(staged.seq_count, if under_surface { 10 } else { 4 });
            assert!(staged.flavour_parents.is_none());
            page.session.apply_update_v1(&bytes)?;
            let post = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
            assert!(staged.matches_post_state(&pre, &post));
            let mut staged_order = V1Order::default();
            assert!(staged.publish(&mut staged_order));
            let mut replayed = V1Order::default();
            replayed.ingest_remote_v1(scan_for_remote_apply(&bytes, false)?.unwrap(), pre, &post);
            assert_eq!(staged_order.next_seq, replayed.next_seq);
            assert_eq!(staged_order.map_seq, replayed.map_seq);
            for order in [&mut staged_order, &mut replayed] {
                let mut entries = [
                    (
                        "a".into(),
                        TypeIdentity::Item(Id::new(1, u64::from(offset) + 1)),
                    ),
                    (
                        "z".into(),
                        TypeIdentity::Item(Id::new(1, u64::from(offset) + 2)),
                    ),
                ];
                order.rank_new(&parent, &mut entries, 2);
                assert_eq!(entries.map(|(key, _)| key), ["z", "a"]);
            }
        }
        Ok(())
    }

    #[test]
    fn inherited_writes_and_noncanonical_flavour_content_disable_filter() -> DocResult {
        for (name, tag, body) in [
            (
                "json",
                2,
                vec![
                    1, 14, b'"', b'a', b'f', b'f', b'i', b'n', b'e', b':', b'f', b'r', b'a', b'm',
                    b'e', b'"',
                ],
            ),
            ("string", 4, {
                let mut b = Vec::new();
                string(&mut b, "affine:frame");
                b
            }),
            ("embed", 5, {
                let mut b = Vec::new();
                string(&mut b, "\"affine:frame\"");
                b
            }),
            ("multiple Any values", 8, {
                let mut b = any_string("affine:frame");
                b[0] = 2;
                b.push(126);
                b
            }),
        ] {
            let mut bytes = vec![1, 2, 1, 0];
            root(&mut bytes, "blocks", "only", 7, &[1]);
            property(&mut bytes, 0, "sys:flavour", tag, &body);
            bytes.push(0);
            let batch = scan_for_remote_apply_fast(&bytes, true)?.unwrap();
            assert!(batch.flavour_parents.is_none(), "{name}");
        }
        for (flavour, replace_block, tag) in [
            ("affine:frame", false, 8),
            ("affine:surface", false, 8),
            ("affine:frame", false, 4),
            ("affine:surface", false, 4),
            ("affine:frame", true, 7),
        ] {
            let mut bytes = vec![1, if replace_block { 4 } else { 3 }, 1, 0];
            root(&mut bytes, "blocks", "only", 7, &[1]);
            property(
                &mut bytes,
                0,
                "sys:flavour",
                8,
                &any_string("affine:paragraph"),
            );
            let mut body = Vec::new();
            match tag {
                4 => string(&mut body, flavour),
                7 => body.push(1),
                8 => body = any_string(flavour),
                _ => unreachable!(),
            }
            bytes.extend([0x80 | tag, 1, u8::from(!replace_block)]);
            bytes.extend(body);
            if replace_block {
                property(&mut bytes, 2, "sys:flavour", 8, &any_string(flavour));
            }
            bytes.push(0);

            let batch = scan_for_remote_apply_fast(&bytes, true)?.unwrap();
            assert!(batch.flavour_parents.is_none(), "{flavour}, tag {tag}");
            let mut page = PageDocSession::new("flavour", 2)?;
            page.apply_remote_update_v1(&bytes)?;
            let order = page.surface_ref_registration();
            if flavour == "affine:frame" {
                assert_eq!(order.frame_ids.as_ref(), ["only"]);
            } else {
                assert_eq!(order.surface_id.as_deref(), Some("only"));
            }
        }
        Ok(())
    }

    #[test]
    fn inherited_children_allow_cold_flavour_registration() -> DocResult {
        let mut bytes = vec![1, 5, 1, 0];
        root(&mut bytes, "blocks", "frame", 7, &[1]);
        property(&mut bytes, 0, "sys:flavour", 8, &any_string("affine:frame"));
        property(&mut bytes, 0, "sys:children", 7, &[0]);
        bytes.extend([8, 0, 1, 2]);
        bytes.extend(any_string("first"));
        bytes.extend([0x88, 1, 3]);
        bytes.extend(any_string("second"));
        bytes.push(0);
        let batch = scan_for_remote_apply_fast(&bytes, true)?.unwrap();
        assert_eq!(batch.flavour_parents.as_deref(), Some(&[Id::new(1, 0)][..]));

        let mut filtered = PageDocSession::new("children", 2)?;
        let mut full = PageDocSession::new("children", 2)?;
        full.registration_order.get_mut().raw_mutation = true;
        filtered.apply_remote_update_v1(&bytes)?;
        full.apply_remote_update_v1(&bytes)?;
        assert_eq!(filtered.encode_update_v1()?, full.encode_update_v1()?);
        assert_eq!(filtered.export_doc_json()?, full.export_doc_json()?);
        assert_eq!(
            filtered.surface_ref_registration(),
            full.surface_ref_registration()
        );
        assert_eq!(
            filtered.surface_ref_registration().frame_ids.as_ref(),
            ["frame"]
        );
        Ok(())
    }

    #[test]
    fn text_only_scan_does_not_read_state_and_keyed_scan_checks_dependencies() -> DocResult {
        let text = [1, 1, 2, 0, 0x84, 1, 3, 1, b'x', 0];
        let mut scan = RemoteOrderScan::scan(&text, &V1Order::default(), true)?;
        assert!(
            scan.prepare(|| panic!("Text needs no order state"))?
                .is_none()
        );

        let keyed = [1, 1, 2, 0, 0x27, 0, 1, 3, 1, b'x', 1, 0];
        for (clock, ready) in [(3, false), (4, true)] {
            let mut scan = RemoteOrderScan::scan(&keyed, &V1Order::default(), true)?;
            let mut pre = StateVector::default();
            pre.set_max(1, clock);
            assert!(scan.prepare(|| Ok(pre))?.is_some());
            assert_eq!(matches!(scan.headers, RemoteHeaders::Staged(_)), ready);
            if let RemoteHeaders::Staged(batch) = scan.headers {
                assert!(batch.flavour_parents.is_none());
            }
        }
        Ok(())
    }

    #[test]
    fn skip_zero_text_and_malformed_frames_keep_preflight_behavior() -> DocResult {
        let skipped = [1, 1, 1, 0, 10, 1, 0];
        let mut zero_text = vec![1, 4, 1, 0];
        root(&mut zero_text, "other", "text", 7, &[2]);
        zero_text.extend([4, 0, 1, 0, 2, b'a', b'b', 0x84, 1, 2, 0]);
        root(&mut zero_text, "other", "tail", 8, &[1, 126]);
        zero_text.extend([1, 1, 1, 2, 2]);
        for bytes in [&skipped[..], &zero_text[..]] {
            let scan = RemoteOrderScan::scan(bytes, &V1Order::default(), true)?;
            assert!(!matches!(scan.headers, RemoteHeaders::Staged(_)));
        }
        let malformed: &[&[u8]] = &[
            &[1, 1, 1, 0, 11, 0],
            &[0, 0, 0],
            &[0, 1, 1, 1, 0],
            &[
                0, 1, 1, 1, 255, 255, 255, 255, 255, 255, 255, 255, 255, 1, 1,
            ],
        ];
        let mut page = PageDocSession::new("preflight", 2)?;
        let before = page.encode_state_vector_v1()?;
        for bytes in malformed {
            let err = page.apply_remote_update_v1(bytes).unwrap_err();
            assert!(matches!(err, crate::DocError::Codec(_)));
            assert_eq!(page.encode_state_vector_v1()?, before);
            assert!(page.drain_unclaimed_commits().commits.is_empty());
        }
        Ok(())
    }

    fn order_state(
        page: &PageDocSession,
    ) -> (bool, StateVector, std::collections::HashMap<Id, u64>, u64) {
        let registration = page.registration_order.borrow();
        let order = &registration.v1_order;
        (
            order.has_pending(),
            order.missing.clone(),
            order.map_seq.clone(),
            order.next_seq,
        )
    }

    #[test]
    fn open_transaction_keeps_legacy_error_order_and_ordering_state() -> DocResult {
        use crate::DocError::Codec;

        let mut page = PageDocSession::new("transaction", 2)?;
        let before = order_state(&page);
        let state = page.encode_state_vector_v1()?;
        page.session.begin_tx(SessionTxOrigin::Untracked)?;
        let unknown_tag = [1, 1, 1, 0, 11, 1, 1, b'r', 0];
        assert!(matches!(
            page.apply_remote_update_v1(&unknown_tag),
            Err(Codec(JwstCodecError::IncompleteDocument(message))) if message == "Invalid V1 content tag"
        ));
        assert_eq!(order_state(&page), before);

        for bytes in &[
            &[0, 0, 0][..],
            &[
                0, 1, 1, 1, 255, 255, 255, 255, 255, 255, 255, 255, 255, 1, 1,
            ],
            &[1, 1, 1, 1, 0x27, 1, 1, b'r', 1, b'k', 1, 0],
        ] {
            assert!(matches!(
                page.apply_remote_update_v1(bytes),
                Err(Codec(JwstCodecError::OpenTransactionFrame))
            ));
            assert_eq!(order_state(&page), before);
            assert_eq!(page.encode_state_vector_v1()?, state);
            assert!(page.drain_unclaimed_commits().commits.is_empty());
        }
        Ok(())
    }

    #[test]
    fn rejected_scanned_update_leaves_ordering_state_unchanged() -> DocResult {
        let mut bytes = vec![2, 1, 1, 0];
        root(&mut bytes, "blocks", "a", 7, &[1]);
        bytes.extend([1, 3, 0]);
        root(&mut bytes, "blocks", "b", 7, &[1]);
        bytes.push(0);
        let mut page = PageDocSession::new("no-progress", 2)?;
        let before = order_state(&page);
        let state = page.encode_state_vector_v1()?;
        assert!(matches!(
            RemoteOrderScan::scan(&bytes, &V1Order::default(), true)?.headers,
            RemoteHeaders::Scanned(_)
        ));
        let err = page
            .apply_remote_update_v1_with_budget(&bytes, 0)
            .unwrap_err();
        assert!(matches!(err, crate::DocError::Codec(error) if error.is_integration_step_budget()));
        assert!(page.drain_unclaimed_commits().commits.is_empty());
        assert_eq!(page.encode_state_vector_v1()?, state);
        assert_eq!(order_state(&page), before);

        let gap = [1, 1, 1, 1, 0x27, 1, 1, b'r', 1, b'k', 1, 0];
        assert!(page.apply_remote_update_v1(&gap)?.commits.is_empty());
        assert!(page.registration_order.borrow().v1_order.has_pending());
        Ok(())
    }

    #[test]
    fn missing_clocks_require_scanned_order_even_when_pending_is_empty() -> DocResult {
        let mut bytes = vec![1, 1, 1, 0];
        root(&mut bytes, "blocks", "frame", 7, &[1]);
        bytes.push(0);
        let mut order = V1Order::default();
        assert!(matches!(
            RemoteOrderScan::scan(&bytes, &order, true)?.headers,
            RemoteHeaders::Staged(_)
        ));
        order.missing.set_min(3, 0);
        assert!(!order.has_pending());
        assert!(matches!(
            RemoteOrderScan::scan(&bytes, &order, true)?.headers,
            RemoteHeaders::Scanned(_)
        ));
        Ok(())
    }

    #[test]
    fn hidden_pending_and_partial_apply_use_the_actual_state_vector() -> DocResult {
        let mut first = vec![1, 1, 1, 0];
        root(&mut first, "blocks", "frame", 7, &[1]);
        first.push(0);
        let mut hidden = vec![1, 2, 2, 0, 0x87, 1, 0, 1];
        hidden.extend([0x28, 0, 2, 0]);
        string(&mut hidden, "sys:flavour");
        hidden.extend(any_string("affine:frame"));
        hidden.push(0);
        let mut page = PageDocSession::new("pending", 3)?;
        assert!(page.session.apply_update_v1(&hidden)?.is_empty());
        assert!(!page.registration_order.borrow().v1_order.has_pending());
        assert!(StateVector::decode_v1(page.encode_state_vector_v1()?)?.is_empty());
        page.apply_remote_update_v1(&first)?;
        let post = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        assert_eq!(post.get(&1), 1);
        assert_eq!(post.get(&2), 2);
        assert_eq!(
            page.surface_ref_registration().frame_ids.as_ref(),
            ["frame"]
        );

        let mut update = vec![1, 8, 1, 0];
        for (clock, key) in ["z", "a", "y", "b"].into_iter().enumerate() {
            root(&mut update, "blocks", key, 7, &[1]);
            property(
                &mut update,
                (2 * clock) as u8,
                "sys:flavour",
                8,
                &any_string("affine:frame"),
            );
        }
        update.push(0);
        let mut full = PageDocSession::new("partial", 3)?;
        full.apply_remote_update_v1(&update)?;
        let mut partial = PageDocSession::new("partial", 3)?;
        assert!(
            partial
                .apply_remote_update_v1_with_budget(&update, 4)
                .is_err()
        );
        assert!(!partial.drain_unclaimed_commits().commits.is_empty());
        let post = StateVector::decode_v1(partial.encode_state_vector_v1()?)?;
        assert!(post.get(&1) > 0 && post.get(&1) < 8);
        assert!(partial.registration_order.borrow().v1_order.has_pending());
        partial.apply_remote_update_v1(&update)?;
        assert_eq!(
            partial.surface_ref_registration().frame_ids,
            full.surface_ref_registration().frame_ids
        );
        assert_eq!(partial.export_doc_json()?, full.export_doc_json()?);
        assert_eq!(partial.encode_update_v1()?, full.encode_update_v1()?);
        Ok(())
    }

    #[test]
    fn arena_u32_limit() {
        let mut arena = Arena {
            inline_limit: 4,
            ..Arena::default()
        };
        let inline = arena.copy("字x").unwrap();
        let wide = arena.copy("🙂").unwrap();
        let empty = arena.copy("").unwrap();
        assert_eq!(inline, ArenaRange { start: 0, len: 4 });
        assert_eq!(
            wide,
            ArenaRange {
                start: 0,
                len: WIDE_LEN
            }
        );
        assert_eq!(arena.get(inline), Some("字x"));
        let item = CompactEntry::item(Id::new(1, 0), wide);
        let CompactEntry::Item { key, .. } = item else {
            panic!("Expected an item entry");
        };
        assert_eq!(arena.get(ArenaRange::unpack(key)), Some("🙂"));
        assert_eq!(arena.get(empty), Some(""));
        arena.clear();
        assert!(arena.wide.is_empty());
        assert_eq!(arena.get(wide), None);
    }
}
