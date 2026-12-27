// SPDX-License-Identifier: MPL-2.0
//! Laravel's burst limiter refills every twelve seconds at five/minute.
//! Reserve before credential work to enforce a rolling window under overlap.
use laravel::{Result, cache, time::ToSpan};
use serde::{Deserialize, Serialize};

const LIMIT: usize = 5;
const WINDOW_MS: i64 = 60_000;

#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    expires: i64,
    failed: bool,
}

pub(super) enum Outcome {
    Success,
    Invalid,
    Error,
}

pub(super) struct Attempt {
    key: String,
    pub id: String,
}

impl Attempt {
    pub async fn reserve(key: String) -> Result<Self> {
        let attempt = Self {
            key: format!("achrix:login:{key}"),
            id: uuid::Uuid::new_v4().to_string(),
        };
        attempt.update(None).await?;
        Ok(attempt)
    }

    pub async fn finish(self, outcome: Outcome) -> Result<()> {
        self.update(Some(outcome)).await
    }

    // Only serialize the short cache transition, never the database or hash work.
    async fn update(&self, outcome: Option<Outcome>) -> Result<()> {
        cache::lock(&format!("{}:lock", self.key), 10.seconds())?
            .block(5.seconds())
            .get(|| async {
                let mut entries = cache::get::<Vec<Entry>>(&self.key)
                    .await?
                    .unwrap_or_default();
                let now = laravel::now().timestamp().as_millisecond();
                transition(&mut entries, now, &self.id, outcome)?;
                if entries.is_empty() {
                    cache::forget(&self.key).await?;
                } else {
                    cache::put(&self.key, entries, WINDOW_MS.milliseconds()).await?;
                }
                Ok(())
            })
            .await
    }
}

fn transition(
    entries: &mut Vec<Entry>,
    now: i64,
    id: &str,
    outcome: Option<Outcome>,
) -> Result<()> {
    entries.retain(|entry| entry.expires > now);
    let Some(outcome) = outcome else {
        if entries.len() >= LIMIT {
            return Err(laravel::abort(429));
        }
        entries.push(Entry {
            id: id.to_owned(),
            expires: now + WINDOW_MS,
            failed: false,
        });
        return Ok(());
    };
    let Some(index) = entries
        .iter()
        .position(|entry| entry.id == id && !entry.failed)
    else {
        return Ok(());
    };
    match outcome {
        Outcome::Invalid => entries[index].failed = true,
        Outcome::Error => {
            entries.swap_remove(index);
        }
        Outcome::Success => entries.retain(|entry| !entry.failed && entry.id != id),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_and_expired_completions_only_release_their_own_reservation() -> Result<()> {
        let mut entries = Vec::new();
        for id in ["late", "success", "pending", "wrong", "error"] {
            transition(&mut entries, 0, id, None)?;
        }
        assert_eq!(
            transition(&mut entries, 1, "full", None)
                .unwrap_err()
                .status()
                .as_u16(),
            429
        );
        transition(&mut entries, 2, "error", Some(Outcome::Error))?;
        transition(&mut entries, 3, "next", None)?;
        transition(&mut entries, 4, "wrong", Some(Outcome::Invalid))?;
        transition(&mut entries, 5, "success", Some(Outcome::Success))?;
        assert_eq!(entries.len(), 3);
        transition(&mut entries, WINDOW_MS, "new", None)?;
        transition(&mut entries, WINDOW_MS, "new", Some(Outcome::Invalid))?;
        for outcome in [Outcome::Error, Outcome::Success] {
            transition(&mut entries, WINDOW_MS, "late", Some(outcome))?;
            assert_eq!(entries.len(), 2);
            assert!(entries.iter().any(|e| e.id == "new" && e.failed));
        }
        Ok(())
    }
}
