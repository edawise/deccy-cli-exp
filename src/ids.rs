//! Node ids: 128 bits rendered as 32 reverse-hex characters (`0→'z'`, `15→'k'`, so the whole
//! alphabet is `k..z` and sorts high, like jj), plus the shortest-unique-prefix rule id lookup
//! uses — 8 characters minimum, with ambiguity refusing and naming its candidates. New ids come
//! from the OS CSPRNG, except under `DECCY_ID_SEED`, where they are derived from the seed and an
//! attempt counter so a fresh store reproduces the same id sequence. A later call differs only
//! when its caller passes a `taken` predicate that claims earlier ids; without that set the seeded
//! sequence starts over. A `DECCY_ID_SEED` that is set but empty refuses: an empty override is
//! invalid, not a quiet request for entropy.
//!
//! Decision: pouvsykppxynykyovrslllkzyvvkzqmp — Give each decision a stable id and each version a hash.

use crate::canonical::DOMAIN_ID;
use crate::refusal::{self, Refusal};

/// Digit value → character. `0` is `'z'`, `15` is `'k'`.
pub const ALPHABET: &[u8; 16] = b"zyxwvutsrqponmlk";
/// Number of reverse-hex characters in one 128-bit id.
pub const ID_LEN: usize = 32;
/// Shortest prefix a reader may use to name an id; shorter strings refuse even when unique.
pub const MIN_PREFIX: usize = 8;

/// Encode 16 bytes as 32 reverse-hex characters, high nibble first.
pub fn encode(bytes: [u8; 16]) -> String {
    let mut out = String::with_capacity(ID_LEN);
    for byte in bytes {
        out.push(ALPHABET[(byte >> 4) as usize] as char);
        out.push(ALPHABET[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decode 32 reverse-hex characters back to 16 bytes, refusing wrong lengths and every character
/// outside `k..z` by naming the offending id and character.
pub fn decode(text: &str) -> Result<[u8; 16], Refusal> {
    let bytes = text.as_bytes();
    if bytes.len() != ID_LEN {
        return Err(Refusal::new(format!(
            "id {text} is {} characters, not {ID_LEN}",
            bytes.len()
        ))
        .with_evidence("ids are 32 reverse-hex characters (alphabet k..z)"));
    }
    let mut out = [0u8; 16];
    for (index, pair) in bytes.chunks(2).enumerate() {
        let [high, low] = pair else {
            return Err(bad_character(text, bytes[index * 2]));
        };
        let high = match nibble(*high) {
            Some(value) => value,
            None => return Err(bad_character(text, *high)),
        };
        let low = match nibble(*low) {
            Some(value) => value,
            None => return Err(bad_character(text, *low)),
        };
        out[index] = (high << 4) | low;
    }
    Ok(out)
}

fn nibble(character: u8) -> Option<u8> {
    ALPHABET
        .iter()
        .position(|candidate| *candidate == character)
        .map(|position| position as u8)
}

fn bad_character(text: &str, character: u8) -> Refusal {
    Refusal::new(format!("id {text} contains {:?}", character as char))
        .with_evidence("ids use only k..z (reverse hex: z is 0, k is 15)")
}

/// The first 16 bytes of `blake3("deccy-id\n" ++ seed ++ "\n" ++ attempt)`, reverse-hex encoded,
/// so a seed and an attempt counter reproduce ids exactly and every attempt is distinct.
pub fn seeded_candidate(seed: &str, attempt: u64) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_ID);
    hasher.update(seed.as_bytes());
    hasher.update(b"\n");
    hasher.update(attempt.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    encode(bytes)
}

/// The `DECCY_ID_SEED` override as UTF-8, if it is set and non-blank. A non-UTF-8 or empty seed
/// refuses rather than falling back to entropy: only an unset variable means "draw from the
/// CSPRNG".
pub fn seed() -> Result<Option<String>, Refusal> {
    match std::env::var_os("DECCY_ID_SEED") {
        None => Ok(None),
        Some(raw) => {
            let seed = raw
                .into_string()
                .map_err(|bad| refusal::non_utf8_override("DECCY_ID_SEED", &bad))?;
            if seed.trim().is_empty() {
                Err(refusal::empty_override("DECCY_ID_SEED", &seed))
            } else {
                Ok(Some(seed))
            }
        }
    }
}

/// A fresh id that `taken` does not already claim.
///
/// With `DECCY_ID_SEED` set the id is the first seeded candidate that is free, so a fresh store
/// reproduces the same ids; otherwise it is 16 CSPRNG bytes. Every refusal names either the bad
/// override or the exhausted source of entropy.
pub fn new_id(taken: impl Fn(&str) -> bool) -> Result<String, Refusal> {
    match seed()? {
        Some(seed) => Ok(first_free_seeded(&seed, &taken)),
        None => from_entropy(&taken),
    }
}

fn first_free_seeded(seed: &str, taken: &impl Fn(&str) -> bool) -> String {
    for attempt in 0..u64::MAX {
        let candidate = seeded_candidate(seed, attempt);
        if !taken(&candidate) {
            return candidate;
        }
    }
    seeded_candidate(seed, u64::MAX)
}

fn from_entropy(taken: &impl Fn(&str) -> bool) -> Result<String, Refusal> {
    for _ in 0..64 {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|error| {
            Refusal::new("no OS entropy available for an id")
                .with_evidence(format!("getrandom: {error}"))
        })?;
        let candidate = encode(bytes);
        if !taken(&candidate) {
            return Ok(candidate);
        }
    }
    Err(Refusal::new("could not draw a free id")
        .with_evidence("64 draws all collided with existing ids"))
}

/// Resolve a user-written prefix against `(display_id, payload)` pairs.
///
/// An exact id wins; otherwise the prefix must be at least [`MIN_PREFIX`] characters and match
/// exactly one id. Ambiguity refuses and lists every candidate; an unknown prefix and a short one
/// refuse by name, so no lookup silently guesses an id.
pub fn resolve<'a, T>(prefix: &str, items: &'a [(String, T)]) -> Result<(&'a str, &'a T), Refusal> {
    if let Some((id, payload)) = items.iter().find(|(id, _)| id == prefix) {
        return Ok((id.as_str(), payload));
    }
    if prefix.len() < MIN_PREFIX {
        return Err(Refusal::new(format!(
            "prefix {prefix:?} is shorter than {MIN_PREFIX} characters"
        ))
        .with_evidence("ids resolve from a prefix of 8 or more characters"));
    }
    let candidates: Vec<&'a (String, T)> = items
        .iter()
        .filter(|(id, _)| id.starts_with(prefix))
        .collect();
    match candidates.as_slice() {
        [] => Err(Refusal::new(format!("no id starts with prefix {prefix:?}"))
            .with_evidence(format!("{} ids were considered", items.len()))),
        [only] => Ok((only.0.as_str(), &only.1)),
        many => {
            let mut refusal = Refusal::new(format!(
                "prefix {prefix:?} is ambiguous: {} ids match",
                many.len()
            ))
            .with_evidence("use a longer prefix");
            for (id, _) in many {
                refusal = refusal.with_evidence(format!("  {id}"));
            }
            Err(refusal)
        }
    }
}

/// Display form of `id` inside `known`: its shortest unique prefix, never shorter than
/// [`MIN_PREFIX`], and the whole id when nothing shorter is unique.
pub fn abbreviate(known: &[String], id: &str) -> String {
    if !id.is_ascii() {
        return id.to_string();
    }
    for length in MIN_PREFIX..=id.len() {
        let prefix = &id[..length];
        if known
            .iter()
            .filter(|other| other.starts_with(prefix))
            .count()
            == 1
        {
            return prefix.to_string();
        }
    }
    id.to_string()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn alphabet_is_reverse_hex() {
        assert_eq!(encode([0x00; 16]), "z".repeat(ID_LEN));
        assert_eq!(encode([0xff; 16]), "k".repeat(ID_LEN));
        assert_eq!(encode([0x0f; 16]), "zk".repeat(16));
        let all: Vec<char> = (0..16)
            .map(|value| ALPHABET[value as usize] as char)
            .collect();
        assert_eq!(all, "zyxwvutsrqponmlk".chars().collect::<Vec<_>>());
        let text = encode([
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ]);
        assert!(text.chars().all(|c| ('k'..='z').contains(&c)));
        assert_eq!(text.len(), ID_LEN);
    }

    #[test]
    fn encode_decode_round_trips() {
        for pattern in [0x00u8, 0xff, 0x5a, 0x81] {
            let bytes = [pattern; 16];
            assert_eq!(decode(&encode(bytes)).unwrap(), bytes);
        }
        let bytes = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        assert_eq!(decode(&encode(bytes)).unwrap(), bytes);
    }

    #[test]
    fn decode_refuses_wrong_length_and_foreign_characters_by_name() {
        let short = decode("zyx").unwrap_err();
        assert!(short.reason.contains("zyx"), "{short}");
        assert!(short.reason.contains("3 characters"), "{short}");
        let long = decode(&"z".repeat(33)).unwrap_err();
        assert!(long.reason.contains("33 characters"), "{long}");
        let mut digit = "z".repeat(31);
        digit.push('1');
        let digit = decode(&digit).unwrap_err();
        assert!(digit.reason.contains('1'), "{digit}");
        let upper = decode(&"Z".repeat(ID_LEN)).unwrap_err();
        assert!(upper.reason.contains('Z'), "{upper}");
    }

    #[test]
    fn seeded_candidates_are_deterministic_and_distinct() {
        let first = seeded_candidate("seed-a", 0);
        assert_eq!(first, seeded_candidate("seed-a", 0));
        assert_ne!(first, seeded_candidate("seed-a", 1));
        assert_ne!(first, seeded_candidate("seed-b", 0));
        assert_eq!(first.len(), ID_LEN);
        assert!(first.chars().all(|c| ('k'..='z').contains(&c)));
    }

    #[test]
    fn seeded_candidate_matches_an_independent_domain_golden() {
        // Computed by a throwaway program using blake3 directly on
        // `deccy-id\nseed\n0`, taking the first 16 bytes and reverse-hex encoding them.
        assert_eq!(
            seeded_candidate("seed", 0),
            "zvynlyossromryrnolqmnryrsowlmpuz"
        );
        assert_eq!(
            seeded_candidate("seed", 1),
            "tyownrszynztqnquoyvrkskpuqqzloyy"
        );
        assert_eq!(seeded_candidate("seed", 0).len(), ID_LEN);
    }

    #[test]
    fn seeded_ids_skip_ids_that_are_already_taken() {
        let free = seeded_candidate("seed", 1);
        let id = first_free_seeded("seed", &|candidate: &str| candidate != free);
        assert_eq!(id, free);
    }

    #[test]
    fn seeded_sequence_repeats_until_the_caller_supplies_a_taken_set() {
        let first = seeded_candidate("seed", 0);
        assert_eq!(
            first_free_seeded("seed", &|_| false),
            first,
            "without a taken set the sequence starts over"
        );
        assert_eq!(
            first_free_seeded("seed", &|candidate| candidate == first),
            seeded_candidate("seed", 1),
            "with a taken set it advances"
        );
    }

    #[test]
    fn entropy_ids_retry_when_the_id_is_taken() {
        let draws = Cell::new(0u32);
        let id = from_entropy(&|_| {
            let seen = draws.get();
            draws.set(seen + 1);
            seen == 0
        })
        .unwrap();
        assert_eq!(draws.get(), 2);
        assert_eq!(id.len(), ID_LEN);
        assert!(id.chars().all(|c| ('k'..='z').contains(&c)));
    }

    #[test]
    fn exact_id_wins_over_a_prefix_of_another() {
        let items = vec![
            ("zyxwvutsrqponmlkzyxwvutsrqponmlk".to_string(), "first"),
            ("zyxwvutsrqponmlkzyxwvutsrqponmlk2".to_string(), "second"),
        ];
        let (id, payload) = resolve("zyxwvutsrqponmlkzyxwvutsrqponmlk", &items).unwrap();
        assert_eq!(
            (id, *payload),
            ("zyxwvutsrqponmlkzyxwvutsrqponmlk", "first")
        );
    }

    #[test]
    fn unique_prefix_resolves() {
        let items = vec![
            ("zyxwvutsrqponmlkzyxwvutsrqponmlk".to_string(), 1u8),
            ("kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk".to_string(), 2u8),
        ];
        let (id, payload) = resolve("zyxwvuts", &items).unwrap();
        assert_eq!(id, "zyxwvutsrqponmlkzyxwvutsrqponmlk");
        assert_eq!(*payload, 1);
    }

    #[test]
    fn short_prefix_is_refused_even_when_unique() {
        let items = vec![("zyxwvutsrqponmlkzyxwvutsrqponmlk".to_string(), ())];
        let refusal = resolve("zyxwvut", &items).unwrap_err();
        assert!(refusal.reason.contains("zyxwvut"), "{refusal}");
        assert!(refusal.reason.contains("shorter than 8"), "{refusal}");
    }

    #[test]
    fn ambiguous_prefix_refuses_listing_candidates() {
        let items = vec![
            ("kkkkkkkkaaaaaaaaaaaaaaaaaaaaaaaa".to_string(), 1u8),
            ("kkkkkkkkbbbbbbbbbbbbbbbbbbbbbbbb".to_string(), 2u8),
        ];
        let refusal = resolve("kkkkkkkk", &items).unwrap_err();
        assert!(refusal.reason.contains("ambiguous"), "{refusal}");
        assert!(refusal.reason.contains("kkkkkkkk"), "{refusal}");
        assert_eq!(refusal.evidence.len(), 3);
        assert!(refusal.evidence[1].contains("kkkkkkkkaaaa"));
        assert!(refusal.evidence[2].contains("kkkkkkkkbbbb"));
    }

    #[test]
    fn unknown_prefix_refuses() {
        let items = vec![("kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk".to_string(), ())];
        let refusal = resolve("zyxwvuts", &items).unwrap_err();
        assert!(refusal.reason.contains("zyxwvuts"), "{refusal}");
        assert!(refusal.reason.contains("no id starts with"), "{refusal}");
    }

    #[test]
    fn abbreviate_takes_the_shortest_unique_prefix() {
        let known = vec![
            "kkkkkkkkaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            "kkkkkkkkbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
        ];
        assert_eq!(abbreviate(&known, &known[0]), "kkkkkkkka".to_string());
        assert_eq!(abbreviate(&known, &known[1]), "kkkkkkkkb".to_string());
        let single = vec!["zyxwvutsrqponmlkzyxwvutsrqponmlk".to_string()];
        assert_eq!(abbreviate(&single, &single[0]), "zyxwvuts");
        let long = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk".to_string();
        assert_eq!(abbreviate(&[long.clone(), long.clone()], &long), long);
    }
}
