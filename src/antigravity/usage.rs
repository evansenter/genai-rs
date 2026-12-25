//! Token accounting. The harness reports what the session has used so far,
//! in all and for each trajectory, and a resumed session goes on from what
//! was saved. A turn's own usage is what those counts grew by while it ran.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::protocol::{
    InitializeConversationResponse, ModalityTokenCount, OutputEvent, TrajectoryUsageEntry,
    UsageMetadata,
};

/// The session's latest counts, shared by the driver, which records them,
/// and the agent's handle.
#[derive(Debug, Clone, Default)]
pub(super) struct UsageLedger(Arc<Mutex<Counts>>);

#[derive(Debug, Default)]
struct Counts {
    total: Option<UsageMetadata>,
    by_trajectory: BTreeMap<String, UsageMetadata>,
}

/// What one report added to the counts.
#[derive(Debug)]
pub(super) struct Growth {
    /// In all.
    pub(super) total: UsageMetadata,
    /// The part of `total` each trajectory used.
    pub(super) by_trajectory: Vec<(String, UsageMetadata)>,
}

impl UsageLedger {
    /// The counts a session starts from: a resumed one's are not zero.
    pub(super) fn opened(response: &InitializeConversationResponse) -> Self {
        let mut counts = Counts {
            total: response.cumulative_usage.clone(),
            by_trajectory: BTreeMap::new(),
        };
        counts.update(&response.trajectory_usage);
        Self(Arc::new(Mutex::new(counts)))
    }

    /// Takes the usage a message reports, and returns what it added.
    pub(super) fn record(&self, event: &OutputEvent) -> Option<Growth> {
        let mut counts = self.lock();
        let by_trajectory = event
            .usage_update
            .as_ref()
            .map(|update| counts.update(&update.agents))
            .unwrap_or_default();
        let total = event.usage_metadata.as_ref()?;
        let growth = difference(total, counts.total.as_ref());
        counts.total = Some(total.clone());
        Some(Growth {
            total: growth,
            by_trajectory,
        })
    }

    pub(super) fn total(&self) -> Option<UsageMetadata> {
        self.lock().total.clone()
    }

    pub(super) fn by_trajectory(&self) -> BTreeMap<String, UsageMetadata> {
        self.lock().by_trajectory.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Counts {
    /// Takes the trajectories' counts, and returns what each grew by.
    fn update(&mut self, entries: &[TrajectoryUsageEntry]) -> Vec<(String, UsageMetadata)> {
        let mut grown = Vec::new();
        for entry in entries {
            let (Some(id), Some(usage)) = (&entry.trajectory_id, &entry.usage) else {
                continue;
            };
            let before = self.by_trajectory.insert(id.clone(), usage.clone());
            grown.push((id.clone(), difference(usage, before.as_ref())));
        }
        grown
    }
}

/// `after` less `before`, count by count. Fields this crate does not model
/// are left out: they may not be counts.
pub(super) fn difference(after: &UsageMetadata, before: Option<&UsageMetadata>) -> UsageMetadata {
    let nothing = UsageMetadata::default();
    let before = before.unwrap_or(&nothing);
    let count = |after: Option<u64>, before: Option<u64>| {
        after.map(|after| after.saturating_sub(before.unwrap_or_default()))
    };
    let details = |after: &[ModalityTokenCount], before: &[ModalityTokenCount]| {
        after
            .iter()
            .map(|entry| {
                let earlier = before
                    .iter()
                    .find(|earlier| earlier.modality == entry.modality)
                    .and_then(|earlier| earlier.token_count);
                ModalityTokenCount {
                    modality: entry.modality.clone(),
                    token_count: count(entry.token_count, earlier),
                    ..Default::default()
                }
            })
            .collect()
    };
    UsageMetadata {
        prompt_token_count: count(after.prompt_token_count, before.prompt_token_count),
        cached_content_token_count: count(
            after.cached_content_token_count,
            before.cached_content_token_count,
        ),
        candidates_token_count: count(after.candidates_token_count, before.candidates_token_count),
        thoughts_token_count: count(after.thoughts_token_count, before.thoughts_token_count),
        total_token_count: count(after.total_token_count, before.total_token_count),
        service_tier: after.service_tier.clone(),
        prompt_tokens_details: details(&after.prompt_tokens_details, &before.prompt_tokens_details),
        cache_tokens_details: details(&after.cache_tokens_details, &before.cache_tokens_details),
        candidates_tokens_details: details(
            &after.candidates_tokens_details,
            &before.candidates_tokens_details,
        ),
        tool_use_prompt_tokens_details: details(
            &after.tool_use_prompt_tokens_details,
            &before.tool_use_prompt_tokens_details,
        ),
        extra: Default::default(),
    }
}

/// Adds `more` to a turn's usage. Nothing used leaves it as it is.
pub(super) fn add(usage: &mut Option<UsageMetadata>, more: &UsageMetadata) {
    let used = [
        more.prompt_token_count,
        more.cached_content_token_count,
        more.candidates_token_count,
        more.thoughts_token_count,
        more.total_token_count,
    ]
    .into_iter()
    .flatten()
    .any(|count| count > 0);
    if !used {
        return;
    }
    let Some(sum) = usage else {
        *usage = Some(more.clone());
        return;
    };
    add_count(&mut sum.prompt_token_count, more.prompt_token_count);
    add_count(
        &mut sum.cached_content_token_count,
        more.cached_content_token_count,
    );
    add_count(&mut sum.candidates_token_count, more.candidates_token_count);
    add_count(&mut sum.thoughts_token_count, more.thoughts_token_count);
    add_count(&mut sum.total_token_count, more.total_token_count);
    if more.service_tier.is_some() {
        sum.service_tier.clone_from(&more.service_tier);
    }
    for (sum, more) in [
        (&mut sum.prompt_tokens_details, &more.prompt_tokens_details),
        (&mut sum.cache_tokens_details, &more.cache_tokens_details),
        (
            &mut sum.candidates_tokens_details,
            &more.candidates_tokens_details,
        ),
        (
            &mut sum.tool_use_prompt_tokens_details,
            &more.tool_use_prompt_tokens_details,
        ),
    ] {
        for entry in more {
            match sum
                .iter_mut()
                .find(|known| known.modality == entry.modality)
            {
                Some(known) => add_count(&mut known.token_count, entry.token_count),
                None => sum.push(entry.clone()),
            }
        }
    }
}

fn add_count(sum: &mut Option<u64>, more: Option<u64>) {
    if let Some(more) = more {
        *sum = Some(sum.unwrap_or_default().saturating_add(more));
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
