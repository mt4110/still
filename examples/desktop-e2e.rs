#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use std::path::PathBuf;
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().context("Missing fixture root")?);
    let report = PathBuf::from(args.next().context("Missing report path")?);
    let mut system_trash = false;
    let mut native_picker = false;
    for flag in args {
        if flag == "--system-trash" {
            ensure!(!system_trash, "Duplicate --system-trash");
            system_trash = true;
        } else if flag == "--native-picker" {
            ensure!(!native_picker, "Duplicate --native-picker");
            native_picker = true;
        } else {
            anyhow::bail!("Unrecognized desktop E2E flag");
        }
    }
    still::run_desktop_e2e(&root, &report, system_trash, native_picker)
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The native desktop E2E runner requires macOS.");
    std::process::exit(1);
}
