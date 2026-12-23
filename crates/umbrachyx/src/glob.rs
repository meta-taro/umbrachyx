//! Globs as Redis writes them, for `SCAN ... MATCH` and for asking which
//! recorded listings a key may have come back in: `*` for any run, `?`
//! for one byte, `[abc]`, `[^abc]` and `[a-z]` for one of a set, and `\`
//! to take the next byte as it is.
//!
//! A pattern comes from a client, and is matched against many keys, so
//! the match takes time in proportion to the pattern's length times the
//! key's, whatever the pattern: every token but `*` matches exactly one
//! byte, so on a mismatch only the last `*` needs to take one byte more,
//! and no other choice is ever made again. Trying every way each `*`
//! could stretch, as a recursive matcher does, took about a second for
//! `*?*?*?*?*?*?*?*?*?*?*?*?*?*?x` against one 30-byte key.

/// What the token at `at` in a pattern does with one byte of a key.
enum Step {
    /// A `*`: any run, from none.
    Star,
    /// The byte matched; the pattern goes on here.
    Matched(usize),
    Failed,
}

/// Whether `key` matches `pattern`.
pub fn matches(pattern: &[u8], key: &[u8]) -> bool {
    let (mut at, mut next) = (0, 0);
    // Where the pattern goes on after the last `*`, and how much of the
    // key that `*` has taken so far.
    let mut star: Option<(usize, usize)> = None;
    while next < key.len() {
        match step(pattern, at, key[next]) {
            Step::Star => {
                at += 1;
                star = Some((at, next));
                continue;
            }
            Step::Matched(after) => {
                at = after;
                next += 1;
                continue;
            }
            Step::Failed => {}
        }
        let Some((after_star, taken)) = star else {
            return false;
        };
        // The last `*` takes one byte more; the rest is tried again.
        at = after_star;
        next = taken + 1;
        star = Some((after_star, next));
    }
    pattern[at..].iter().all(|&byte| byte == b'*')
}

fn step(pattern: &[u8], at: usize, byte: u8) -> Step {
    let Some(&token) = pattern.get(at) else {
        return Step::Failed;
    };
    let matched = |is: bool, after: usize| {
        if is {
            Step::Matched(after)
        } else {
            Step::Failed
        }
    };
    match token {
        b'*' => Step::Star,
        b'?' => Step::Matched(at + 1),
        b'[' => match class(&pattern[at + 1..], byte) {
            Some((is_in, after)) => matched(is_in, pattern.len() - after.len()),
            // No closing `]`: the `[` is an ordinary byte.
            None => matched(byte == b'[', at + 1),
        },
        b'\\' if at + 1 < pattern.len() => matched(pattern[at + 1] == byte, at + 2),
        literal => matched(literal == byte, at + 1),
    }
}

/// Whether `byte` is in the set that starts `pattern` (just after `[`), and
/// the pattern after its `]`; `None` if there is no `]`.
fn class(pattern: &[u8], byte: u8) -> Option<(bool, &[u8])> {
    let (negated, mut rest) = match pattern.split_first() {
        Some((b'^', rest)) => (true, rest),
        _ => (false, pattern),
    };
    let mut found = false;
    loop {
        match rest {
            [] => return None,
            [b']', after @ ..] => return Some((found != negated, after)),
            [b'\\', escaped, after @ ..] => {
                found |= *escaped == byte;
                rest = after;
            }
            [low, b'-', high, after @ ..] if *high != b']' => {
                let (low, high) = ((*low).min(*high), (*low).max(*high));
                found |= (low..=high).contains(&byte);
                rest = after;
            }
            [single, after @ ..] => {
                found |= *single == byte;
                rest = after;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{class, matches};

    /// The matcher this replaced, which tries every way each `*` could
    /// stretch: kept to say what a match is.
    fn by_every_way(pattern: &[u8], key: &[u8]) -> bool {
        match pattern.split_first() {
            None => key.is_empty(),
            Some((b'*', rest)) => (0..=key.len()).any(|skip| by_every_way(rest, &key[skip..])),
            Some((b'?', rest)) => !key.is_empty() && by_every_way(rest, &key[1..]),
            Some((b'[', rest)) => {
                let Some((&first, key_rest)) = key.split_first() else {
                    return false;
                };
                match class(rest, first) {
                    Some((true, after)) => by_every_way(after, key_rest),
                    Some((false, _)) => false,
                    None => first == b'[' && by_every_way(rest, key_rest),
                }
            }
            Some((b'\\', [escaped, rest @ ..])) => {
                key.first() == Some(escaped) && by_every_way(rest, &key[1..])
            }
            Some((&byte, rest)) => key.first() == Some(&byte) && by_every_way(rest, &key[1..]),
        }
    }

    #[test]
    fn globs_match_as_redis_does() {
        let cases: [(&str, &str, bool); 18] = [
            ("*", "", true),
            ("player/*", "player/7/gems", true),
            ("player/*", "players/7", false),
            ("h?llo", "hello", true),
            ("h?llo", "hllo", false),
            ("h[ae]llo", "hallo", true),
            ("h[ae]llo", "hillo", false),
            ("h[^e]llo", "hallo", true),
            ("h[^e]llo", "hello", false),
            ("h[a-b]llo", "hbllo", true),
            ("h[a-b]llo", "hcllo", false),
            ("a\\*b", "a*b", true),
            ("a\\*b", "axb", false),
            ("a[b", "a[b", true),
            ("*a*b", "xaxxb", true),
            ("*a*b", "xaxxbx", false),
            ("a\\", "a\\", true),
            ("**x", "x", true),
        ];
        for (pattern, key, expected) in cases {
            assert_eq!(
                matches(pattern.as_bytes(), key.as_bytes()),
                expected,
                "{pattern} against {key}"
            );
        }
    }

    /// Every pattern of a few tokens against every short key: the same
    /// answer as trying every way.
    #[test]
    fn it_answers_as_trying_every_way_does() {
        let tokens: [&[u8]; 8] = [b"*", b"?", b"a", b"b", b"[ab]", b"[^a]", b"\\*", b"["];
        let keys: Vec<Vec<u8>> = (0..5u32)
            .flat_map(|len| {
                (0..3u32.pow(len)).map(move |n| {
                    (0..len)
                        .map(|place| b"ab*"[(n / 3u32.pow(place) % 3) as usize])
                        .collect()
                })
            })
            .collect();
        let mut patterns: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..3 {
            let longer: Vec<Vec<u8>> = patterns
                .iter()
                .flat_map(|pattern| {
                    tokens
                        .iter()
                        .map(move |token| [pattern.as_slice(), token].concat())
                })
                .collect();
            patterns.extend(longer);
        }
        for pattern in &patterns {
            for key in &keys {
                assert_eq!(
                    matches(pattern, key),
                    by_every_way(pattern, key),
                    "{} against {}",
                    String::from_utf8_lossy(pattern),
                    String::from_utf8_lossy(key)
                );
            }
        }
    }

    #[test]
    fn a_pattern_made_to_backtrack_takes_no_longer_than_any_other() {
        let pattern = b"*?*?*?*?*?*?*?*?*?*?*?*?*?*?x";
        let key = [b'a'; 30];
        let started = Instant::now();

        for _ in 0..1_000 {
            assert!(!matches(pattern, &key));
        }

        assert!(
            started.elapsed() < Duration::from_millis(200),
            "a thousand matches took {:?}",
            started.elapsed()
        );
    }
}
