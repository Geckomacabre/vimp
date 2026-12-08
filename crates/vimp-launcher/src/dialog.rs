//! Windows' own file dialogs (pick a folder, a zip to open, a zip to save), shown by PowerShell
//! so the launcher needs no extra crates. Each call blocks until the player closes the dialog: run
//! it on its own thread. None: cancelled, or the dialog could not be shown.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// A PowerShell string literal.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Standard base64 (for -EncodedCommand).
fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= c.len() { T[(n >> shift) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// The script around a dialog: a hidden topmost owner so the dialog opens in front of the launcher;
/// the chosen path goes to stdout as UTF-8.
fn script(body: &str) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false\n\
         Add-Type -AssemblyName System.Windows.Forms\n\
         [System.Windows.Forms.Application]::EnableVisualStyles()\n\
         $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true; ShowInTaskbar = $false }}\n\
         {body}\n\
         if ($d.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{ [Console]::Out.Write($(if ($d -is [System.Windows.Forms.FolderBrowserDialog]) {{ $d.SelectedPath }} else {{ $d.FileName }})) }}\n"
    )
}

fn run(body: &str) -> Option<PathBuf> {
    let utf16: Vec<u8> = script(body).encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut c = Command::new(crate::launch::powershell());
    c.args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &base64(&utf16)]);
    c.stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let out = c.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim_start_matches('\u{feff}').trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

pub fn pick_folder(title: &str) -> Option<PathBuf> {
    run(&format!("$d = New-Object System.Windows.Forms.FolderBrowserDialog\n$d.Description = {}\n$d.ShowNewFolderButton = $false", quote(title)))
}

pub fn pick_zip(title: &str) -> Option<PathBuf> {
    run(&format!(
        "$d = New-Object System.Windows.Forms.OpenFileDialog\n$d.Title = {}\n$d.Filter = 'Zip files (*.zip)|*.zip|All files (*.*)|*.*'\n$d.CheckFileExists = $true",
        quote(title)
    ))
}

pub fn save_zip(title: &str, file_name: &str) -> Option<PathBuf> {
    run(&format!(
        "$d = New-Object System.Windows.Forms.SaveFileDialog\n$d.Title = {}\n$d.Filter = 'Zip files (*.zip)|*.zip'\n$d.DefaultExt = 'zip'\n$d.AddExtension = $true\n$d.OverwritePrompt = $true\n$d.FileName = {}",
        quote(title),
        quote(file_name)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        for (raw, b64) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(raw.as_bytes()), b64, "{raw}");
        }
    }

    /// The whole pipeline (encoded script, hidden PowerShell, UTF-8 output) with a stand-in dialog
    /// that answers OK at once: no window is shown.
    #[cfg(windows)]
    #[test]
    fn a_chosen_path_comes_back() {
        let path = "C:\\some folder\\Säves ü.zip";
        let body = format!(
            "$d = [pscustomobject]@{{ FileName = {} }}\n$d | Add-Member -MemberType ScriptMethod -Name ShowDialog -Value {{ param($o) [System.Windows.Forms.DialogResult]::OK }}",
            quote(path)
        );
        assert_eq!(run(&body), Some(PathBuf::from(path)));
        let cancel = "$d = [pscustomobject]@{ FileName = 'x' }\n$d | Add-Member -MemberType ScriptMethod -Name ShowDialog -Value { param($o) [System.Windows.Forms.DialogResult]::Cancel }";
        assert_eq!(run(cancel), None);
    }

    #[test]
    fn quotes_are_doubled() {
        assert_eq!(quote("it's"), "'it''s'");
        assert!(script("$d = 1").contains("$d = 1\n"));
    }
}
