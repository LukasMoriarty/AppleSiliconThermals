use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// Root-owned helper installed by the README steps; the sudoers rule allows exactly this path.
pub const PATH: &str = "/usr/local/libexec/apple-silicon-fan-control";
// Test seam: names a stand-in for the broker so tests never write host fans.
const OVERRIDE_VAR: &str = "AST_BROKER";

fn program() -> std::path::PathBuf {
    std::env::var_os(OVERRIDE_VAR).map_or_else(|| PATH.into(), Into::into)
}

/// True when the broker exists and is executable, like `[[ -x $broker ]]` in helper.sh.
pub fn installed() -> bool {
    std::fs::metadata(program())
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Run `sudo -n <broker> <action>` with inherited stdio, as helper.sh does, and return the
/// broker's exit code. The sudoers rule limits `action` to `auto` or a 4-digit RPM.
pub fn run(action: &str) -> std::io::Result<i32> {
    let status = match std::env::var_os(OVERRIDE_VAR) {
        Some(program) => Command::new(program).arg(action).status()?,
        None => Command::new("sudo").args(["-n", PATH, action]).status()?,
    };
    Ok(status.code().unwrap_or(1))
}
