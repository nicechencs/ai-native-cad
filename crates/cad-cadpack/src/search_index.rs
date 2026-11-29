//! Case-insensitive substring search across assembly names and part numbers.

use std::collections::HashMap;

type Trigram = [char; 3];

/// A substring index over pairs of fields, in source insertion order.
///
/// Postings index overlapping triples of lowercased Unicode scalar values.
/// Queries shorter than three characters scan the normalized fields directly.
#[derive(Clone, Debug, Default)]
pub struct TrigramIndex {
    fields: Vec<[String; 2]>,
    postings: HashMap<Trigram, Vec<usize>>,
}

impl TrigramIndex {
    /// Index `(name, part_number)` pairs in the order supplied.
    pub fn new<'a>(entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let entries = entries.into_iter();
        let mut fields = Vec::with_capacity(entries.size_hint().0);
        let mut postings = HashMap::<Trigram, Vec<usize>>::new();
        for (name, part_number) in entries {
            let entry = [name.to_lowercase(), part_number.to_lowercase()];
            for field in &entry {
                for trigram in trigrams(field) {
                    let positions = postings.entry(trigram).or_default();
                    if positions.last() != Some(&fields.len()) {
                        positions.push(fields.len());
                    }
                }
            }
            fields.push(entry);
        }
        Self { fields, postings }
    }

    /// Return up to `limit` matching entry positions, in insertion order.
    ///
    /// The query must occur entirely within one field. An empty query matches
    /// every entry, including entries with no name or part number.
    pub fn search(&self, query: &str, limit: usize) -> Vec<usize> {
        if limit == 0 {
            return Vec::new();
        }
        let query = query.to_lowercase();
        let matches = |&position: &usize| {
            self.fields[position]
                .iter()
                .any(|field| field.contains(&query))
        };
        let mut keys: Vec<_> = trigrams(&query).collect();
        if keys.is_empty() {
            return (0..self.fields.len()).filter(matches).take(limit).collect();
        }
        keys.sort_unstable();
        keys.dedup();
        let mut lists = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(postings) = self.postings.get(&key) else {
                return Vec::new();
            };
            lists.push(postings);
        }
        lists.sort_unstable_by_key(|positions| positions.len());
        let (shortest, others) = lists.split_first().expect("nonempty trigram query");

        // Verify exact substrings: grams may occur out of order or be split
        // across the fields, and repeated grams may occur fewer times.
        shortest
            .iter()
            .copied()
            .filter(|position| {
                others
                    .iter()
                    .all(|list| list.binary_search(position).is_ok())
            })
            .filter(matches)
            .take(limit)
            .collect()
    }
}

fn trigrams(text: &str) -> impl Iterator<Item = Trigram> + '_ {
    let chars = text.chars();
    chars
        .clone()
        .zip(chars.clone().skip(1))
        .zip(chars.skip(2))
        .map(|((a, b), c)| [a, b, c])
}
