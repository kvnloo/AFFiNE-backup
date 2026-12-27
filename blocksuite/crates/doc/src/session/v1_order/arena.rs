use std::num::NonZeroU64;

use y_octo::Id;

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
        if self.text.capacity() > 64 * 1024 {
            self.text.shrink_to(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
