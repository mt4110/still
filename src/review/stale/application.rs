use super::criteria::{Assessment, Criteria, Dates};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Copy)]
pub(super) enum Order {
    Size,
    Modified,
    Created,
}

const ORDERS: [Order; 3] = [Order::Size, Order::Modified, Order::Created];

// The heap evicts its greatest entry. Unknown dates sort after all known dates.
pub(super) type Match = (
    (bool, Option<SystemTime>),
    Reverse<u64>,
    SystemTime,
    PathBuf,
    Dates,
);

impl Order {
    fn key(self, dates: &Dates) -> (bool, Option<SystemTime>) {
        let date = match self {
            Self::Size => return (false, None),
            Self::Modified => dates.modified,
            Self::Created => dates.created,
        };
        (date.is_none(), date)
    }
}

#[derive(Default)]
pub(super) struct Matches {
    pub(super) ranked: [BinaryHeap<Match>; 3],
    pub(super) total: usize,
    pub(super) skipped: usize,
    pub(super) unknown_age: usize,
    pub(super) checked: usize,
    pub(super) below_minimum: usize,
    pub(super) too_recent: usize,
}

impl Matches {
    pub(super) fn record(&mut self, criteria: &Criteria, path: PathBuf, size: u64, dates: Dates) {
        self.checked += 1;
        let activity = match criteria.assess(size, dates) {
            Assessment::Match(activity) => activity,
            Assessment::BelowMinimum => {
                self.below_minimum += 1;
                return;
            }
            Assessment::TooRecent => {
                self.too_recent += 1;
                return;
            }
            Assessment::UnknownAge => {
                self.unknown_age += 1;
                return;
            }
        };
        self.total += 1;
        for (heap, order) in self.ranked.iter_mut().zip(ORDERS) {
            let row = (
                order.key(&dates),
                Reverse(size),
                activity,
                path.clone(),
                dates,
            );
            if heap.len() < 100 {
                heap.push(row);
            } else if let Some(mut worst) = heap.peek_mut() {
                if row < *worst {
                    *worst = row;
                }
            }
        }
    }
}

pub(super) struct Batch<'a> {
    combined: &'a Mutex<Matches>,
    local: Matches,
}

impl<'a> Batch<'a> {
    pub(super) fn new(combined: &'a Mutex<Matches>) -> Self {
        Self {
            combined,
            local: Matches::default(),
        }
    }

    pub(super) fn observe(&mut self, criteria: &Criteria, entry: Option<(PathBuf, u64, Dates)>) {
        if let Some((path, size, dates)) = entry {
            self.local.record(criteria, path, size, dates);
        } else {
            self.local.skipped += 1;
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        let mut combined = self.combined.lock().expect("scan results");
        combined.total += self.local.total;
        combined.skipped += self.local.skipped;
        combined.unknown_age += self.local.unknown_age;
        combined.checked += self.local.checked;
        combined.below_minimum += self.local.below_minimum;
        combined.too_recent += self.local.too_recent;
        for (combined, local) in combined.ranked.iter_mut().zip(&mut self.local.ranked) {
            combined.append(local);
            while combined.len() > 100 {
                combined.pop();
            }
        }
    }
}
