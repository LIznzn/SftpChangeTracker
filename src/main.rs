#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    sftp_change_tracker::ui::run()
}

#[cfg(not(windows))]
fn main() {
    println!("sftp-change-tracker 的图形界面仅支持 Windows 10/11 x64。");
}
