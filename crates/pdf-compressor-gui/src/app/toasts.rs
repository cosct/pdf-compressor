use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use super::{
    locale, messages,
    notices::{Notice, NoticeTone},
};

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub notice: Notice,
    /// Explicit titles from the original createNotice call sites stay literal.
    /// Backend notices continue to resolve their title from the current locale.
    pub title: Option<String>,
    pub paused: bool,
}

#[derive(Debug)]
struct ToastTiming {
    deadline: Option<Instant>,
    remaining: Duration,
}

#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
    timings: HashMap<u64, ToastTiming>,
}

impl Toasts {
    pub fn push(&mut self, notice: Notice) -> u64 {
        self.push_at(notice, Instant::now())
    }

    pub fn push_with_title(&mut self, notice: Notice, title: impl Into<String>) -> u64 {
        self.push_with_title_at(notice, Some(title.into()), Instant::now())
    }

    pub fn push_at(&mut self, notice: Notice, now: Instant) -> u64 {
        self.push_with_title_at(notice, None, now)
    }

    pub fn push_with_title_at(
        &mut self,
        notice: Notice,
        title: Option<String>,
        now: Instant,
    ) -> u64 {
        // Keep the structured payload rather than freezing localized strings.
        // Identical notices do not append another card or restart its timer.
        if let Some(toast) = self.items.iter().find(|toast| {
            toast.notice.tone == notice.tone
                && toast.notice.code == notice.code
                && toast.notice.values == notice.values
                && toast.notice.fallback == notice.fallback
                && toast.title == title
        }) {
            return toast.id;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        let remaining = auto_dismiss_delay(
            notice.tone,
            &title.clone().unwrap_or_else(|| notice_title(&notice)),
            &messages::notice_text(&notice),
        );
        self.timings.insert(
            id,
            ToastTiming {
                deadline: Some(now + remaining),
                remaining,
            },
        );
        self.items.push(Toast {
            id,
            notice,
            title,
            paused: false,
        });
        id
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        self.timings.remove(&id);
        let before = self.items.len();
        self.items.retain(|toast| toast.id != id);
        self.items.len() != before
    }

    pub fn pause(&mut self, id: u64) -> bool {
        self.pause_at(id, Instant::now())
    }

    pub fn pause_at(&mut self, id: u64, now: Instant) -> bool {
        let Some(toast) = self.items.iter_mut().find(|toast| toast.id == id) else {
            return false;
        };
        if let Some(timing) = self.timings.get_mut(&id)
            && let Some(deadline) = timing.deadline.take()
        {
            timing.remaining = deadline.saturating_duration_since(now);
        }
        toast.paused = true;
        true
    }

    pub fn resume(&mut self, id: u64) -> bool {
        self.resume_at(id, Instant::now())
    }

    pub fn resume_at(&mut self, id: u64, now: Instant) -> bool {
        let Some(timing) = self.timings.get_mut(&id) else {
            return false;
        };
        if timing.deadline.is_none() {
            if timing.remaining.is_zero() {
                return self.dismiss(id);
            }
            timing.deadline = Some(now + timing.remaining);
        }
        if let Some(toast) = self.items.iter_mut().find(|toast| toast.id == id) {
            toast.paused = false;
            true
        } else {
            false
        }
    }

    /// Returns the earliest expiry instant across all unpaused toasts.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.timings
            .values()
            .filter_map(|timing| timing.deadline)
            .min()
    }

    /// Expires every unpaused toast whose deadline has elapsed. Paused notices
    /// have no deadline, so expiration never consumes their saved remaining time.
    pub fn expire(&mut self, now: Instant) -> bool {
        let expired: HashSet<_> = self
            .timings
            .iter()
            .filter_map(|(&id, timing)| {
                timing
                    .deadline
                    .filter(|deadline| *deadline <= now)
                    .map(|_| id)
            })
            .collect();
        if expired.is_empty() {
            return false;
        }
        self.items.retain(|toast| !expired.contains(&toast.id));
        self.timings.retain(|id, _| !expired.contains(id));
        true
    }

    pub fn items(&self) -> &[Toast] {
        &self.items
    }
}

fn auto_dismiss_delay(tone: NoticeTone, title: &str, body: &str) -> Duration {
    let base: u64 = match tone {
        NoticeTone::Danger => 10_000,
        NoticeTone::Warning | NoticeTone::Neutral => 6_000,
        NoticeTone::Success => 4_000,
    };
    // JavaScript String.length counts UTF-16 code units, not Unicode scalars.
    let longest = title
        .encode_utf16()
        .count()
        .max(body.encode_utf16().count());
    let bonus = (longest as u64).saturating_mul(60);
    Duration::from_millis(base.saturating_add(bonus).min(20_000))
}

pub(super) fn notice_title_key(notice: &Notice) -> String {
    let fixed = match notice.code.as_str() {
        "preset:saved" => Some("settings.presetSavedTitle"),
        "quick:saved" => Some("quick.savedTitle"),
        "queue:restoredMissing" => Some("composable.notices.restoreSkippedTitle"),
        "scan:pipeline" => Some("composable.notices.scanPipelineTitle"),
        _ => None,
    };
    if let Some(key) = fixed {
        return key.to_owned();
    }
    let bucket = if notice.code.starts_with("error.") {
        "error"
    } else {
        "backend"
    };
    let key = format!("{bucket}.{}.title", notice.code);
    let values = notice
        .values
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect::<Vec<_>>();
    if locale::translate_in(&locale::current(), &format!("legacy.{key}"), &values).is_some() {
        key
    } else if notice.tone == NoticeTone::Danger
        || bucket == "error"
        || notice.code == "queue:locked"
    {
        "app.alertTitle".to_owned()
    } else {
        "composable.notices.backendNoteTitle".to_owned()
    }
}

fn notice_title(notice: &Notice) -> String {
    let key = notice_title_key(notice);
    let values = notice
        .values
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect::<Vec<_>>();
    locale::translate_in(&locale::current(), &format!("legacy.{key}"), &values).unwrap_or(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::notices::NoticeTone;
    use std::collections::BTreeMap;

    fn notice() -> Notice {
        Notice {
            code: "compress.warning.outputNotSmaller".into(),
            tone: NoticeTone::Warning,
            values: BTreeMap::new(),
            fallback: "No smaller output.".into(),
            context: None,
        }
    }

    #[test]
    fn explicit_titles_are_preserved_counted_and_part_of_duplicate_identity() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let title = "Literal %{title} ".repeat(12);
        let id = toasts.push_with_title_at(notice(), Some(title.clone()), now);
        let delay = auto_dismiss_delay(NoticeTone::Warning, &title, "No smaller output.");
        assert_eq!(toasts.items()[0].title.as_deref(), Some(title.as_str()));
        assert_eq!(toasts.items()[0].notice, notice());
        assert_eq!(toasts.timings[&id].deadline, Some(now + delay));
        assert_eq!(
            toasts.push_with_title_at(notice(), Some(title), now + Duration::from_secs(1)),
            id
        );
        assert_eq!(toasts.timings[&id].deadline, Some(now + delay));
        let second = toasts.push_with_title(notice(), "A different explicit title");
        assert_ne!(second, id);
        assert_eq!(toasts.items().len(), 2);
        let backend = toasts.push_at(notice(), now);
        assert_ne!(backend, id);
        assert_eq!(toasts.items()[2].title, None);
    }

    #[test]
    fn dismiss_pause_and_resume_are_scoped_by_toast_id() {
        let mut toasts = Toasts::default();
        let first = toasts.push(notice());
        let mut second_notice = notice();
        second_notice.fallback = "A different output was not smaller.".into();
        let second = toasts.push(second_notice);
        assert!(toasts.pause(first));
        assert!(toasts.items()[0].paused);
        assert!(toasts.resume(first));
        assert!(!toasts.items()[0].paused);
        assert!(toasts.dismiss(first));
        assert_eq!(toasts.items().len(), 1);
        assert_eq!(toasts.items()[0].id, second);
        assert!(!toasts.dismiss(first));
    }

    #[test]
    fn delays_match_the_old_tone_bases_and_twenty_second_cap() {
        for (tone, base) in [
            (NoticeTone::Danger, 10_000),
            (NoticeTone::Warning, 6_000),
            (NoticeTone::Success, 4_000),
            (NoticeTone::Neutral, 6_000),
        ] {
            assert_eq!(
                auto_dismiss_delay(tone, "", ""),
                Duration::from_millis(base)
            );
            assert_eq!(
                auto_dismiss_delay(tone, "abcd", "a"),
                Duration::from_millis(base + 240)
            );
            assert_eq!(
                auto_dismiss_delay(tone, "", &"a".repeat(1_000)),
                Duration::from_secs(20)
            );
        }
    }

    #[test]
    fn delay_counts_the_longest_utf16_run_not_bytes_or_scalar_values() {
        assert_eq!(
            auto_dismiss_delay(NoticeTone::Warning, "", "\u{10400}"),
            Duration::from_millis(6_120)
        );
        assert_eq!(
            auto_dismiss_delay(NoticeTone::Warning, "", "a"),
            Duration::from_millis(6_060)
        );
        assert_eq!(
            auto_dismiss_delay(NoticeTone::Warning, "abcd", "\u{10400}"),
            Duration::from_millis(6_240)
        );
        assert_eq!(
            auto_dismiss_delay(NoticeTone::Success, "汉字", ""),
            Duration::from_millis(4_120)
        );
    }

    #[test]
    fn duplicate_push_keeps_the_existing_id_and_original_deadline() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let id = toasts.push_at(notice(), now);
        let deadline = toasts.timings[&id].deadline;
        assert_eq!(toasts.push_at(notice(), now + Duration::from_secs(3)), id);
        assert_eq!(toasts.items.len(), 1);
        assert_eq!(toasts.timings.len(), 1);
        assert_eq!(toasts.timings[&id].deadline, deadline);
        for changed in [
            Notice {
                tone: NoticeTone::Danger,
                ..notice()
            },
            Notice {
                code: "different.code".into(),
                ..notice()
            },
            Notice {
                fallback: "Different body.".into(),
                ..notice()
            },
            Notice {
                values: BTreeMap::from([("path".into(), "/different.pdf".into())]),
                ..notice()
            },
        ] {
            assert_ne!(toasts.push_at(changed, now), id);
        }
        assert_eq!(toasts.items.len(), 5);
        assert_eq!(toasts.timings.len(), 5);
    }

    #[test]
    fn expiration_removes_the_card_and_timing_at_its_exact_deadline() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let id = toasts.push_at(notice(), now);
        let deadline = toasts.timings[&id].deadline.unwrap();
        assert!(!toasts.expire(deadline - Duration::from_millis(1)));
        assert_eq!(toasts.items.len(), 1);
        assert!(toasts.expire(deadline));
        assert!(toasts.items.is_empty());
        assert!(toasts.timings.is_empty());
        assert!(!toasts.expire(deadline + Duration::from_secs(1)));
        assert!(!toasts.pause_at(id, deadline));
        assert!(!toasts.resume_at(id, deadline));
    }

    #[test]
    fn pause_and_resume_preserve_remaining_time_without_rearming_twice() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let id = toasts.push_at(notice(), now);
        let original = toasts.timings[&id].remaining;
        assert!(toasts.pause_at(id, now + Duration::from_secs(1)));
        let remaining = original - Duration::from_secs(1);
        assert_eq!(toasts.timings[&id].remaining, remaining);
        assert_eq!(toasts.timings[&id].deadline, None);
        assert!(toasts.items[0].paused);
        assert!(toasts.pause_at(id, now + Duration::from_secs(10)));
        assert_eq!(toasts.timings[&id].remaining, remaining);
        assert!(!toasts.expire(now + Duration::from_secs(100)));
        let resumed = now + Duration::from_secs(100);
        assert!(toasts.resume_at(id, resumed));
        assert!(!toasts.items[0].paused);
        let deadline = resumed + remaining;
        assert_eq!(toasts.timings[&id].deadline, Some(deadline));
        assert!(toasts.resume_at(id, resumed + Duration::from_secs(1)));
        assert_eq!(toasts.timings[&id].deadline, Some(deadline));
        assert!(!toasts.expire(deadline - Duration::from_millis(1)));
        assert!(toasts.expire(deadline));
    }

    #[test]
    fn resuming_an_exhausted_paused_timer_dismisses_instead_of_restarting() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let id = toasts.push_at(notice(), now);
        let deadline = toasts.timings[&id].deadline.unwrap();
        assert!(toasts.pause_at(id, deadline));
        assert_eq!(toasts.timings[&id].remaining, Duration::ZERO);
        assert!(!toasts.expire(deadline + Duration::from_secs(100)));
        assert!(toasts.resume_at(id, deadline + Duration::from_secs(100)));
        assert!(toasts.items.is_empty());
        assert!(toasts.timings.is_empty());
    }

    #[test]
    fn dismiss_clears_only_its_own_timing() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        let first = toasts.push_at(notice(), now);
        let second = toasts.push_at(
            Notice {
                fallback: "Another notice.".into(),
                ..notice()
            },
            now,
        );
        let second_deadline = toasts.timings[&second].deadline;
        assert!(toasts.pause_at(first, now + Duration::from_secs(1)));
        assert!(toasts.dismiss(first));
        assert!(!toasts.timings.contains_key(&first));
        assert_eq!(toasts.timings[&second].deadline, second_deadline);
        assert_eq!(toasts.items[0].id, second);
        assert!(!toasts.dismiss(first));
    }

    #[test]
    fn next_deadline_tracks_earliest_unpaused_toast_only() {
        let now = Instant::now();
        let mut toasts = Toasts::default();
        assert_eq!(toasts.next_deadline(), None);

        let danger = toasts.push_at(
            Notice {
                tone: NoticeTone::Danger,
                ..notice()
            },
            now,
        );
        let success = toasts.push_at(
            Notice {
                tone: NoticeTone::Success,
                ..notice()
            },
            now,
        );
        let success_deadline = toasts.timings[&success].deadline.unwrap();
        let danger_deadline = toasts.timings[&danger].deadline.unwrap();
        assert!(success_deadline < danger_deadline);
        assert_eq!(toasts.next_deadline(), Some(success_deadline));

        assert!(toasts.pause_at(success, now + Duration::from_secs(1)));
        assert_eq!(toasts.next_deadline(), Some(danger_deadline));

        assert!(toasts.pause_at(danger, now + Duration::from_secs(1)));
        assert_eq!(toasts.next_deadline(), None);

        assert!(toasts.resume_at(success, now + Duration::from_secs(2)));
        assert_eq!(toasts.next_deadline(), toasts.timings[&success].deadline);

        assert!(toasts.dismiss(success));
        assert_eq!(toasts.next_deadline(), None);
    }
}
