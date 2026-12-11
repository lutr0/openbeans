use std::{
    env,
    path::{Path, PathBuf},
    process::{Child, Command},
};

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};

// Windows can deny overwriting a mapped executable. Wait in a separate OS process,
// then issue one same-volume rename. Never move or delete the old name first.
const REPLACE: &str = r#"
$ErrorActionPreference = 'Stop'
$source = $env:OPENBEANS_STAGED_EXE
$destination = $env:OPENBEANS_DESTINATION_EXE
$replaced = $false
try {
    $parent = Get-Process -Id ([int]$env:OPENBEANS_UPDATER_PID) -ErrorAction SilentlyContinue
    if ($null -ne $parent -and !$parent.WaitForExit(20000)) {
        throw 'The updater did not exit in time. No update was installed.'
    }
    Add-Type -Name Native -Namespace OpenBeans -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll", EntryPoint = "MoveFileExW", ExactSpelling = true, CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
public static extern bool MoveFileEx(string source, string destination, uint flags);
'@
    # MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH, without MOVEFILE_COPY_ALLOWED.
    $code = 0
    for ($attempt = 0; $attempt -lt 25; $attempt++) {
        if ([OpenBeans.Native]::MoveFileEx($source, $destination, 9)) {
            $replaced = $true
            break
        }
        $code = [System.Runtime.InteropServices.Marshal]::GetLastWin32Error()
        if ($code -ne 5 -and $code -ne 32) {
            break
        }
        Start-Sleep -Milliseconds 100
    }
    if (!$replaced) {
        throw "Could not replace OpenBeans (Windows error $code). Close other OpenBeans processes and try again."
    }
    Write-Output 'OpenBeans update installed.'
} finally {
    if (!$replaced -and (Test-Path -LiteralPath $source)) {
        Remove-Item -LiteralPath $source -ErrorAction SilentlyContinue
    }
}
exit 0
"#;

pub(super) fn replace_after_exit(source: &Path, destination: &Path, pid: u32) -> Result<Child> {
    let powershell = PathBuf::from(env::var_os("SystemRoot").context("SystemRoot is not set")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let script = STANDARD.encode(
        REPLACE
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    Command::new(powershell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
        ])
        .arg(script)
        .env("OPENBEANS_STAGED_EXE", source)
        .env("OPENBEANS_DESTINATION_EXE", destination)
        .env("OPENBEANS_UPDATER_PID", pid.to_string())
        .spawn()
        .context("Could not start Windows update helper")
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{self, BufRead},
        process::Stdio,
    };

    use super::*;

    #[test]
    fn holds_executable_open_for_replacement() {
        if env::var_os("OPENBEANS_UPDATE_TEST_CHILD").is_some() {
            println!("OPENBEANS_CHILD_READY");
            io::copy(&mut io::stdin().lock(), &mut io::sink()).unwrap();
        }
    }

    #[test]
    fn helper_replaces_only_after_executable_exits() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("candidate.exe");
        let destination = dir.path().join("running.exe");
        fs::write(&source, b"replacement").unwrap();
        let original = fs::copy(env::current_exe().unwrap(), &destination).unwrap();
        let mut running = Command::new(&destination)
            .args([
                "--exact",
                "install::windows::tests::holds_executable_open_for_replacement",
                "--nocapture",
            ])
            .env("OPENBEANS_UPDATE_TEST_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = io::BufReader::new(running.stdout.take().unwrap());
        assert!(
            (&mut stdout)
                .lines()
                .any(|line| line.unwrap().contains("OPENBEANS_CHILD_READY"))
        );
        let helper = replace_after_exit(&source, &destination, running.id());
        let before = fs::metadata(&destination);
        drop(running.stdin.take());
        assert!(running.wait().unwrap().success());
        assert!(helper.unwrap().wait().unwrap().success());
        assert_eq!(before.unwrap().len(), original);
        assert_eq!(fs::read(destination).unwrap(), b"replacement");
        assert!(!source.exists());
    }
}
