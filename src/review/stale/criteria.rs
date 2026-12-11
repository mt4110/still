use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::review) enum AgeBasis {
    #[default]
    LatestActivity,
    #[cfg_attr(
        not(any(
            test,
            all(feature = "desktop", any(target_os = "macos", target_os = "windows"))
        )),
        allow(dead_code)
    )]
    Modified,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Dates {
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

impl Dates {
    pub(super) fn last_activity(&self) -> Option<SystemTime> {
        [self.modified, self.accessed, self.created]
            .into_iter()
            .flatten()
            .max()
    }
}

pub(super) fn meaningful_date(value: std::io::Result<SystemTime>) -> Option<SystemTime> {
    // Reproducible archives can normalize timestamps to the epoch or one
    // second after it. Neither value is evidence of recent or old use.
    value
        .ok()
        .filter(|time| *time >= UNIX_EPOCH + Duration::from_secs(86_400))
}

pub(super) enum Assessment {
    Match(SystemTime),
    BelowMinimum,
    TooRecent,
    UnknownAge,
}

#[derive(Clone, Copy)]
pub(super) struct Criteria {
    pub cutoff: SystemTime,
    pub minimum: u64,
    pub basis: AgeBasis,
}

impl Criteria {
    pub(super) fn assess(&self, size: u64, dates: Dates) -> Assessment {
        if size < self.minimum {
            return Assessment::BelowMinimum;
        }
        let date = match self.basis {
            AgeBasis::LatestActivity => dates.last_activity(),
            AgeBasis::Modified => dates.modified,
        };
        match date {
            Some(date) if date <= self.cutoff => Assessment::Match(date),
            Some(_) => Assessment::TooRecent,
            None => Assessment::UnknownAge,
        }
    }
}
