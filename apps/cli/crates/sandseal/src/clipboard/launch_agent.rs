//! The LaunchAgent that keeps `sandseal clipboard-share` running on a Mac, from login on.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub const LABEL: &str = "io.sandseal.clipboard-share";

fn plist_path() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .context("cannot find the home directory")?
        .join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

fn domain() -> String {
    format!("gui/{}", nix::unistd::getuid())
}

pub fn install(sandseal_dir: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("cannot locate the sandseal binary")?;
    let path = plist_path()?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, plist(&exe, &sandseal_dir.join("clipboard-share.log")))
        .with_context(|| format!("cannot write {}", path.display()))?;

    // Reload, so a setup after an update runs the binary it names now.
    let _ = launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
    let plist = path.to_string_lossy();
    if launchctl(&["bootstrap", &domain(), &plist]).is_err() {
        // bootout returns before the service is fully gone; one retry covers it.
        std::thread::sleep(std::time::Duration::from_secs(1));
        launchctl(&["bootstrap", &domain(), &plist]).context("cannot start the background service")?;
    }
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let _ = launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
    let path = plist_path()?;
    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

fn launchctl(args: &[&str]) -> Result<()> {
    let status = Command::new("launchctl").args(args).stderr(Stdio::null()).status()?;
    if !status.success() {
        bail!("launchctl {} exited with {status}", args.join(" "));
    }
    Ok(())
}

pub fn plist(exe: &Path, log: &Path) -> String {
    let escape = |p: &Path| {
        p.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>clipboard-share</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        escape(exe),
        log = escape(log),
    )
}
