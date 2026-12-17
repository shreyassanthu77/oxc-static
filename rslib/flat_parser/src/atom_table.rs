//! Per-file identifier interner backed by `Buffer.bytes` and Wyhash64.
//!
//! Wyhash matches Zig's `std.hash.Wyhash.hash(seed, input)` bit-for-bit so
//! precomputed hashes can be reused directly in Zig hash maps.

use crate::{
    flat_builder::BuildError,
    types::{Atom, AtomId},
};

pub const PREDEFINED_COUNT: u32 = 32;

const PREDEFINED_TEXTS: [&str; PREDEFINED_COUNT as usize] = [
    "",
    "arguments",
    "eval",
    "default",
    "prototype",
    "constructor",
    "then",
    "length",
    "undefined",
    "NaN",
    "Infinity",
    "globalThis",
    "Symbol",
    "Object",
    "Function",
    "Array",
    "Promise",
    "this",
    "get",
    "set",
    "await",
    "let",
    "static",
    "yield",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "valueOf",
    "toString",
];

#[inline]
pub fn predefined_text(id: AtomId) -> Option<&'static str> {
    PREDEFINED_TEXTS.get(id.0 as usize).copied()
}

#[inline]
pub fn lookup_predefined(bytes: &[u8]) -> Option<AtomId> {
    match bytes.len() {
        0 => Some(AtomId::EMPTY),
        3 => match bytes {
            b"NaN" => Some(AtomId::NAN),
            b"get" => Some(AtomId::GET),
            b"set" => Some(AtomId::SET),
            b"let" => Some(AtomId::LET),
            _ => None,
        },
        4 => match bytes {
            b"eval" => Some(AtomId::EVAL),
            b"then" => Some(AtomId::THEN),
            b"this" => Some(AtomId::THIS),
            _ => None,
        },
        5 => match bytes {
            b"Array" => Some(AtomId::ARRAY),
            b"await" => Some(AtomId::AWAIT),
            b"yield" => Some(AtomId::YIELD),
            _ => None,
        },
        6 => match bytes {
            b"length" => Some(AtomId::LENGTH),
            b"Symbol" => Some(AtomId::SYMBOL),
            b"Object" => Some(AtomId::OBJECT),
            b"static" => Some(AtomId::STATIC),
            b"public" => Some(AtomId::PUBLIC),
            _ => None,
        },
        7 => match bytes {
            b"default" => Some(AtomId::DEFAULT),
            b"Promise" => Some(AtomId::PROMISE),
            b"package" => Some(AtomId::PACKAGE),
            b"private" => Some(AtomId::PRIVATE),
            b"valueOf" => Some(AtomId::VALUE_OF),
            _ => None,
        },
        8 => match bytes {
            b"Infinity" => Some(AtomId::INFINITY),
            b"Function" => Some(AtomId::FUNCTION),
            b"toString" => Some(AtomId::TO_STRING),
            _ => None,
        },
        9 => match bytes {
            b"arguments" => Some(AtomId::ARGUMENTS),
            b"prototype" => Some(AtomId::PROTOTYPE),
            b"undefined" => Some(AtomId::UNDEFINED),
            b"interface" => Some(AtomId::INTERFACE),
            b"protected" => Some(AtomId::PROTECTED),
            _ => None,
        },
        10 => match bytes {
            b"globalThis" => Some(AtomId::GLOBAL_THIS),
            b"implements" => Some(AtomId::IMPLEMENTS),
            _ => None,
        },
        11 => match bytes {
            b"constructor" => Some(AtomId::CONSTRUCTOR),
            _ => None,
        },
        _ => None,
    }
}

const EMPTY_SLOT: u32 = u32::MAX;
const TOMBSTONE_SLOT: u32 = u32::MAX - 1;

/// Open-addressed interner storing dynamic atom bytes inside `FlatBuilder.bytes`.
#[derive(Default)]
pub struct AtomInterner {
    atoms: Vec<Atom>,
    slots: Vec<u32>,
    tombstones: usize,
}

impl AtomInterner {
    pub fn with_capacity(cap: usize) -> Self {
        if cap == 0 {
            return Self::default();
        }
        let slot_cap = (cap * 2).max(16).next_power_of_two();
        Self {
            atoms: Vec::with_capacity(cap),
            slots: vec![EMPTY_SLOT; slot_cap],
            tombstones: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.atoms.len()
    }

    #[inline]
    pub fn atoms(&self) -> &[Atom] {
        &self.atoms
    }

    #[inline]
    pub fn into_atoms(self) -> Vec<Atom> {
        self.atoms
    }

    #[inline]
    pub fn text<'a>(&self, bytes_pool: &'a [u8], id: AtomId) -> &'a [u8] {
        if id.0 < PREDEFINED_COUNT {
            PREDEFINED_TEXTS[id.0 as usize].as_bytes()
        } else {
            let entry = self.atoms[(id.0 - PREDEFINED_COUNT) as usize];
            &bytes_pool[entry.offset as usize..entry.offset as usize + entry.len as usize]
        }
    }

    pub fn intern(
        &mut self,
        bytes_pool: &mut Vec<u8>,
        value: &[u8],
    ) -> Result<AtomId, BuildError> {
        if let Some(id) = lookup_predefined(value) {
            return Ok(id);
        }

        let hash = wyhash(0, value);
        if self.slots.is_empty() || (self.atoms.len() + self.tombstones + 1) * 10 >= self.slots.len() * 7 {
            let new_cap = if self.slots.is_empty() {
                32
            } else if self.atoms.len() * 2 >= self.slots.len() {
                self.slots.len() * 2
            } else {
                // Rehash in place to clear tombstones.
                self.slots.len()
            };
            self.rehash(new_cap);
        }

        let mask = self.slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        let mut first_tombstone: Option<usize> = None;

        loop {
            let slot = self.slots[idx];
            if slot == EMPTY_SLOT {
                let insert_at = first_tombstone.unwrap_or(idx);
                if first_tombstone.is_some() {
                    self.tombstones -= 1;
                }
                let dynamic_idx = u32::try_from(self.atoms.len()).map_err(|_| BuildError::TooManyNodes)?;
                let atom_id_raw = dynamic_idx
                    .checked_add(PREDEFINED_COUNT)
                    .ok_or(BuildError::TooManyNodes)?;
                let len = u32::try_from(value.len()).map_err(|_| BuildError::TextTooLong)?;
                let offset = u32::try_from(bytes_pool.len()).map_err(|_| BuildError::BytesOverflow)?;
                let new_pool_len = bytes_pool
                    .len()
                    .checked_add(value.len())
                    .ok_or(BuildError::BytesOverflow)?;
                if new_pool_len > u32::MAX as usize {
                    return Err(BuildError::BytesOverflow);
                }
                bytes_pool.extend_from_slice(value);
                self.atoms.push(Atom { hash, offset, len });
                self.slots[insert_at] = dynamic_idx;
                return Ok(AtomId(atom_id_raw));
            }
            if slot == TOMBSTONE_SLOT {
                if first_tombstone.is_none() {
                    first_tombstone = Some(idx);
                }
            } else {
                let entry = self.atoms[slot as usize];
                if entry.hash == hash
                    && entry.len as usize == value.len()
                    && &bytes_pool[entry.offset as usize..entry.offset as usize + entry.len as usize] == value
                {
                    return Ok(AtomId(slot + PREDEFINED_COUNT));
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    /// Remove atoms created after `target_len`. Must be called before `bytes_pool` is truncated.
    #[inline]
    pub fn rewind(&mut self, target_len: usize) {
        if self.atoms.len() <= target_len {
            return;
        }
        self.rewind_slow(target_len);
    }

    #[cold]
    fn rewind_slow(&mut self, target_len: usize) {
        let mask = self.slots.len() - 1;
        for dynamic_idx in target_len..self.atoms.len() {
            let hash = self.atoms[dynamic_idx].hash;
            let target = dynamic_idx as u32;
            let mut idx = (hash as usize) & mask;
            loop {
                let slot = self.slots[idx];
                if slot == target {
                    self.slots[idx] = TOMBSTONE_SLOT;
                    self.tombstones += 1;
                    break;
                }
                debug_assert_ne!(slot, EMPTY_SLOT);
                idx = (idx + 1) & mask;
            }
        }
        self.atoms.truncate(target_len);
    }

    #[cold]
    fn rehash(&mut self, new_cap: usize) {
        debug_assert!(new_cap.is_power_of_two());
        let mut new_slots = vec![EMPTY_SLOT; new_cap];
        let mask = new_cap - 1;
        for (i, atom) in self.atoms.iter().enumerate() {
            let mut idx = (atom.hash as usize) & mask;
            while new_slots[idx] != EMPTY_SLOT {
                idx = (idx + 1) & mask;
            }
            new_slots[idx] = i as u32;
        }
        self.slots = new_slots;
        self.tombstones = 0;
    }
}

// ---------------------------------------------------------------------------
// Wyhash (matches Zig std.hash.Wyhash.hash(seed, input) bit-for-bit)
// ---------------------------------------------------------------------------

const SECRET0: u64 = 0xa076_1d64_78bd_642f;
const SECRET1: u64 = 0xe703_7ed1_a0b4_28db;
const SECRET2: u64 = 0x8ebc_6af0_9c88_c6e3;
const SECRET3: u64 = 0x5899_65cc_7537_4cc3;

#[inline]
fn mum(a: u64, b: u64) -> (u64, u64) {
    let x = u128::from(a).wrapping_mul(u128::from(b));
    (x as u64, (x >> 64) as u64)
}

#[inline]
fn mix(a: u64, b: u64) -> u64 {
    let (lo, hi) = mum(a, b);
    lo ^ hi
}

#[inline]
fn read4(data: &[u8]) -> u64 {
    u64::from(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

#[inline]
fn read8(data: &[u8]) -> u64 {
    u64::from_le_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ])
}

#[inline]
pub fn wyhash(seed: u64, input: &[u8]) -> u64 {
    let mut s0 = seed ^ mix(seed ^ SECRET0, SECRET1);
    let len = input.len();
    let (a, b);

    if len <= 16 {
        if len >= 4 {
            let end = len - 4;
            let quarter = (len >> 3) << 2;
            a = (read4(&input[0..]) << 32) | read4(&input[quarter..]);
            b = (read4(&input[end..]) << 32) | read4(&input[end - quarter..]);
        } else if len > 0 {
            a = (u64::from(input[0]) << 16)
                | (u64::from(input[len >> 1]) << 8)
                | u64::from(input[len - 1]);
            b = 0;
        } else {
            a = 0;
            b = 0;
        }
    } else {
        let mut i = 0;
        if len >= 48 {
            let mut s1 = s0;
            let mut s2 = s0;
            while i + 48 < len {
                s0 = mix(read8(&input[i..]) ^ SECRET1, read8(&input[i + 8..]) ^ s0);
                s1 = mix(read8(&input[i + 16..]) ^ SECRET2, read8(&input[i + 24..]) ^ s1);
                s2 = mix(read8(&input[i + 32..]) ^ SECRET3, read8(&input[i + 40..]) ^ s2);
                i += 48;
            }
            s0 ^= s1 ^ s2;
        }
        let rem = &input[i..];
        let mut j = 0;
        while j + 16 < rem.len() {
            s0 = mix(read8(&rem[j..]) ^ SECRET1, read8(&rem[j + 8..]) ^ s0);
            j += 16;
        }
        a = read8(&input[len - 16..]);
        b = read8(&input[len - 8..]);
    }

    let (lo, hi) = mum(a ^ SECRET1, b ^ s0);
    mix(lo ^ SECRET0 ^ (len as u64), hi ^ SECRET1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wyhash_matches_zig_test_vectors() {
        assert_eq!(wyhash(0, b""), 0x409638ee2bde459);
        assert_eq!(wyhash(1, b"a"), 0xa8412d091b5fe0a9);
        assert_eq!(wyhash(2, b"abc"), 0x32dd92e4b2915153);
        assert_eq!(wyhash(3, b"message digest"), 0x8619124089a3a16b);
        assert_eq!(wyhash(4, b"abcdefghijklmnopqrstuvwxyz"), 0x7a43afb61d7f5f40);
        assert_eq!(
            wyhash(5, b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            0xff42329b90e50d58
        );
        assert_eq!(
            wyhash(6, b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            0xc39cab13b115aad3
        );
    }

    #[test]
    fn predefined_roundtrip() {
        for (i, &text) in PREDEFINED_TEXTS.iter().enumerate() {
            let id = lookup_predefined(text.as_bytes()).expect(text);
            assert_eq!(id.0 as usize, i);
            assert_eq!(predefined_text(id), Some(text));
        }
    }
}
