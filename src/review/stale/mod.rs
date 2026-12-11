use super::{bytes, inventory};
mod application;
mod criteria;
mod filesystem;
use crate::cli::{ListFormat, StaleArgs, StaleSort};
use anyhow::{Context, Result};
use application::{Batch, Matches, Order};
pub(super) use criteria::AgeBasis;
use criteria::Criteria;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
#[cfg(all(feature = "desktop", target_os = "macos"))]
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

#[derive(Serialize)]
pub(super) struct Candidate {
    pub path: String,
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    #[serde(skip)]
    pub native_path: PathBuf,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub modified_at: Option<chrono::DateTime<chrono::Utc>>,
    pub accessed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_activity_at: chrono::DateTime<chrono::Utc>,
    pub logical_bytes: u64,
    pub open_state: &'static str,
}

#[derive(Serialize)]
pub(super) struct Report {
    pub root: String,
    pub candidates: Vec<Candidate>,
    #[serde(skip)]
    alternate_orders: [Vec<Candidate>; 3],
    #[serde(skip)]
    order: StaleSort,
    pub omitted: usize,
    pub skipped: usize,
    pub unknown_age: usize,
    pub checked: usize,
    pub below_minimum: usize,
    pub too_recent: usize,
}

impl Report {
    pub(super) fn set_order(&mut self, order: StaleSort) {
        if order != self.order {
            self.alternate_orders[self.order as usize] = std::mem::take(&mut self.candidates);
            self.candidates = std::mem::take(&mut self.alternate_orders[order as usize]);
            self.order = order;
        }
    }
}

impl From<StaleSort> for Order {
    fn from(order: StaleSort) -> Self {
        match order {
            StaleSort::Size => Self::Size,
            StaleSort::Modified => Self::Modified,
            StaleSort::Created => Self::Created,
        }
    }
}

#[derive(Clone, Copy)]
enum ScanMode {
    Cli,
    #[cfg_attr(
        not(any(
            test,
            all(feature = "desktop", any(target_os = "macos", target_os = "windows"))
        )),
        allow(dead_code)
    )]
    Personal {
        include_outputs: bool,
        basis: AgeBasis,
    },
}

pub(super) fn scan(
    root: Option<&Path>,
    older_than_days: u16,
    min_mib: u64,
    sort: StaleSort,
) -> Result<Report> {
    scan_scope(root, older_than_days, min_mib, sort, ScanMode::Cli)
}

#[cfg(all(feature = "desktop", any(target_os = "windows", target_os = "macos")))]
pub(super) fn scan_personal(
    root: Option<&Path>,
    days: u16,
    min_mib: u64,
    sort: StaleSort,
    include_outputs: bool,
    basis: AgeBasis,
) -> Result<Report> {
    scan_scope(
        root,
        days,
        min_mib,
        sort,
        ScanMode::Personal {
            include_outputs,
            basis,
        },
    )
}

fn scan_scope(
    root: Option<&Path>,
    older_than_days: u16,
    min_mib: u64,
    sort: StaleSort,
    mode: ScanMode,
) -> Result<Report> {
    let home = directories::BaseDirs::new().context("Could not locate your home directory")?;
    let home = home.home_dir().canonicalize()?;
    let cutoff = SystemTime::now() - Duration::from_secs(u64::from(older_than_days) * 86_400);
    scan_under(&home, root.unwrap_or(&home), cutoff, min_mib, sort, mode)
}

fn scan_under(
    home: &Path,
    root: &Path,
    cutoff: SystemTime,
    min_mib: u64,
    sort: StaleSort,
    mode: ScanMode,
) -> Result<Report> {
    let (include_outputs, basis) = match mode {
        ScanMode::Cli => (true, AgeBasis::LatestActivity),
        ScanMode::Personal {
            include_outputs,
            basis,
        } => (include_outputs, basis),
    };
    let root = filesystem::scan_root(home, root, include_outputs)?;
    let minimum = min_mib
        .checked_mul(1024 * 1024)
        .context("Minimum size is too large")?;
    let criteria = Criteria {
        cutoff,
        minimum,
        basis,
    };
    let matches = Mutex::new(Matches::default());
    filesystem::visit(&root, include_outputs, || {
        let mut batch = Batch::new(&matches);
        move |file| batch.observe(&criteria, file)
    });
    let Matches {
        ranked,
        total,
        skipped,
        unknown_age,
        checked,
        below_minimum,
        too_recent,
    } = matches.into_inner().unwrap();
    let ranked = ranked.map(std::collections::BinaryHeap::into_sorted_vec);
    // A separate lsof per candidate delays results. The GUI reports that
    // open state was unchecked instead of waiting for those calls.
    let open_states: HashMap<_, _> = if matches!(mode, ScanMode::Personal { .. }) {
        HashMap::new()
    } else {
        ranked[Order::from(sort) as usize]
            .iter()
            .take(20)
            .map(|(_, _, _, path, _)| (path.clone(), filesystem::open_state(path.clone())))
            .collect()
    };
    let mut alternate_orders = ranked.map(|rows| {
        rows.into_iter()
            .map(
                |(_, std::cmp::Reverse(size), activity, path, dates)| Candidate {
                    path: inventory::display(&path),
                    created_at: dates.created.map(Into::into),
                    modified_at: dates.modified.map(Into::into),
                    accessed_at: dates.accessed.map(Into::into),
                    last_activity_at: dates.last_activity().unwrap_or(activity).into(),
                    logical_bytes: size,
                    open_state: open_states.get(&path).copied().unwrap_or("not_checked"),
                    #[cfg(all(feature = "desktop", target_os = "macos"))]
                    native_path: path,
                },
            )
            .collect()
    });
    let mut report = Report {
        root: inventory::display(&root),
        omitted: total.saturating_sub(100),
        candidates: std::mem::take(&mut alternate_orders[StaleSort::Size as usize]),
        alternate_orders,
        order: StaleSort::Size,
        skipped,
        unknown_age,
        checked,
        below_minimum,
        too_recent,
    };
    report.set_order(sort);
    Ok(report)
}

pub fn run(args: &StaleArgs) -> Result<()> {
    let report = scan(
        args.root.as_deref(),
        args.older_than_days,
        args.min_mib,
        args.sort,
    )?;
    match args.format {
        ListFormat::Json => println!("{}", serde_json::to_string(&report)?),
        ListFormat::Text => {
            println!(
                "{} · {} candidates by latest recorded activity (review only)",
                report.root,
                report.candidates.len() + report.omitted
            );
            println!("        Size  Activity    Modified    Created     Last access  Open check          Path");
            for row in &report.candidates {
                println!(
                    "{:>12}  {}  {:10}  {:10}  {:11}  {:18}  {}",
                    bytes(row.logical_bytes),
                    date(Some(row.last_activity_at)),
                    date(row.modified_at),
                    date(row.created_at),
                    date(row.accessed_at),
                    row.open_state,
                    row.path
                );
            }
            println!(
                "{} shown; {} with unknown dates excluded; {} unread entries",
                report.candidates.len(),
                report.unknown_age,
                report.skipped
            );
        }
    }
    Ok(())
}

pub(super) fn date(time: Option<chrono::DateTime<chrono::Utc>>) -> String {
    time.map_or_else(
        || "—".into(),
        |time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use criteria::meaningful_date;
    use std::fs;
    use std::time::UNIX_EPOCH;

    #[test]
    fn recent_access_excludes_an_old_modification_only_in_activity_mode() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let now = SystemTime::now();
        let file = fs::File::create(root.join("old-renewed.bin"))?;
        file.set_len(128 * 1024 * 1024)?;
        file.set_times(
            fs::FileTimes::new()
                .set_accessed(now)
                .set_modified(now - Duration::from_secs(180 * 86_400)),
        )?;
        let cutoff = now - Duration::from_secs(90 * 86_400);
        let latest = scan_under(&root, &root, cutoff, 100, StaleSort::Size, ScanMode::Cli)?;
        assert!(latest.candidates.is_empty());
        assert_eq!(
            (latest.checked, latest.too_recent, latest.below_minimum),
            (1, 1, 0)
        );
        let modified = scan_under(
            &root,
            &root,
            cutoff,
            100,
            StaleSort::Size,
            ScanMode::Personal {
                include_outputs: true,
                basis: AgeBasis::Modified,
            },
        )?;
        assert_eq!(modified.candidates.len(), 1);
        assert_eq!(modified.candidates[0].open_state, "not_checked");
        assert!(
            modified.candidates[0].last_activity_at > modified.candidates[0].modified_at.unwrap()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_selection_fails_but_unreadable_children_are_counted() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return Ok(());
        }
        let fixture = tempfile::tempdir()?;
        let home = fixture.path().canonicalize()?;
        let blocked = home.join("blocked");
        fs::create_dir(&blocked)?;
        fs::write(home.join("visible"), b"candidate")?;
        let original = fs::metadata(&blocked)?.permissions();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000))?;
        let cutoff = SystemTime::now() + Duration::from_secs(600);
        let selection = scan_under(&home, &blocked, cutoff, 0, StaleSort::Size, ScanMode::Cli);
        let parent = scan_under(&home, &home, cutoff, 0, StaleSort::Size, ScanMode::Cli);
        fs::set_permissions(&blocked, original)?;
        assert!(selection.is_err());
        let parent = parent?;
        assert_eq!((parent.candidates.len(), parent.skipped), (1, 1));
        Ok(())
    }

    #[test]
    fn personal_scan_skips_confirmed_project_outputs_but_keeps_other_targets() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        for path in [
            "docs/target",
            "crate/target",
            "web/dist",
            ".hidden",
            "node_modules",
            "Library",
        ] {
            fs::create_dir_all(home.join(path))?;
            fs::write(home.join(path).join("old.bin"), b"data")?;
        }
        fs::write(home.join("crate/Cargo.toml"), b"")?;
        fs::write(home.join("web/package.json"), b"{}")?;
        let cutoff = SystemTime::now() + Duration::from_secs(60);
        let report = scan_under(
            &home,
            &home,
            cutoff,
            0,
            StaleSort::Size,
            ScanMode::Personal {
                include_outputs: false,
                basis: AgeBasis::LatestActivity,
            },
        )?;
        let files: Vec<_> = report
            .candidates
            .iter()
            .filter(|row| row.path.ends_with("old.bin"))
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].open_state, "not_checked");
        assert!(Path::new(&files[0].path).ends_with("docs/target/old.bin"));
        assert!(scan_under(
            &home,
            &home.join("crate/target"),
            cutoff,
            0,
            StaleSort::Size,
            ScanMode::Personal {
                include_outputs: false,
                basis: AgeBasis::LatestActivity,
            }
        )
        .is_err());
        let included = scan_under(
            &home,
            &home,
            cutoff,
            0,
            StaleSort::Size,
            ScanMode::Personal {
                include_outputs: true,
                basis: AgeBasis::LatestActivity,
            },
        )?;
        let files: Vec<_> = included
            .candidates
            .iter()
            .filter(|row| row.path.ends_with("old.bin"))
            .collect();
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|row| row.open_state == "not_checked"));
        let cli = scan_under(&home, &home, cutoff, 0, StaleSort::Size, ScanMode::Cli)?;
        let included_paths: std::collections::BTreeSet<_> = included
            .candidates
            .iter()
            .map(|row| row.path.as_str())
            .collect();
        let cli_paths: std::collections::BTreeSet<_> =
            cli.candidates.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(included_paths, cli_paths);
        let selected = scan_under(
            &home,
            &home.join("crate/target"),
            cutoff,
            0,
            StaleSort::Size,
            ScanMode::Personal {
                include_outputs: true,
                basis: AgeBasis::LatestActivity,
            },
        )?;
        assert_eq!(selected.candidates.len(), 1);
        Ok(())
    }

    #[test]
    fn date_sort_includes_matches_outside_the_largest_hundred() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        for index in 0..101 {
            let file = fs::File::create(home.join(format!("file-{index}")))?;
            file.set_len(index + 1)?;
            file.set_modified(UNIX_EPOCH + Duration::from_secs(86_400 * (index + 2)))?;
        }
        let mut report = scan_under(
            &home,
            &home,
            SystemTime::now() + Duration::from_secs(60),
            0,
            StaleSort::Size,
            ScanMode::Cli,
        )?;
        assert_eq!(report.omitted, 1);
        assert_eq!(report.candidates[0].logical_bytes, 101);
        report.set_order(StaleSort::Modified);
        assert_eq!(report.candidates[0].logical_bytes, 1);
        report.set_order(StaleSort::Created);
        assert_eq!(report.candidates.len(), 100);
        let dates: Vec<_> = report
            .candidates
            .iter()
            .filter_map(|row| row.created_at)
            .collect();
        assert!(dates.windows(2).all(|pair| pair[0] <= pair[1]));
        report.set_order(StaleSort::Size);
        assert_eq!(report.candidates[0].logical_bytes, 101);
        Ok(())
    }

    #[test]
    fn scans_only_old_visible_files_in_scope_and_keeps_largest_first() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?.join("home");
        for dir in ["visible", "Library", ".hidden", "node_modules"] {
            fs::create_dir_all(home.join(dir))?;
        }
        let old = SystemTime::now() - Duration::from_secs(180 * 86_400);
        let cutoff = SystemTime::now() + Duration::from_secs(600);
        let new = cutoff + Duration::from_secs(600);
        for (name, size, timestamp) in [
            ("visible/small.bin", 2, old),
            ("largest.bin", 3, old),
            ("new.bin", 4, new),
            ("recently-opened.bin", 4, old),
            ("Library/old.bin", 4, old),
            (".hidden/old.bin", 4, old),
            ("node_modules/old.bin", 4, old),
            ("secret.pem", 4, old),
        ] {
            let file = fs::File::create(home.join(name))?;
            file.set_len(size * 1024 * 1024)?;
            file.set_modified(timestamp)?;
            if name == "recently-opened.bin" {
                file.set_times(fs::FileTimes::new().set_accessed(new))?;
            }
        }
        let report = scan_under(&home, &home, cutoff, 1, StaleSort::Size, ScanMode::Cli)?;
        let sizes: Vec<_> = report.candidates.iter().map(|r| r.logical_bytes).collect();
        assert_eq!(sizes, [3 * 1024 * 1024, 2 * 1024 * 1024]);
        assert!(scan_under(&home, tmp.path(), cutoff, 1, StaleSort::Size, ScanMode::Cli).is_err());
        assert!(scan_under(
            &home,
            &home.join("Library"),
            cutoff,
            1,
            StaleSort::Size,
            ScanMode::Cli
        )
        .is_err());
        assert_eq!(meaningful_date(Ok(UNIX_EPOCH)), None);
        assert_eq!(
            meaningful_date(Ok(UNIX_EPOCH + Duration::from_secs(1))),
            None
        );
        Ok(())
    }
}
