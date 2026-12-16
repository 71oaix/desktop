//! Desktop-owned zrok v2 provider. Never enable accounts or create reserved names.
use crate::{
    events,
    model::{Secrets, Workspace},
    process::ManagedProcess,
    storage::private_write,
};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

// zrok's headless output can contain request paths, query strings, and
// account identifiers. Never persist raw provider output; emit only these
// allowlisted events, including one exact readiness marker.
pub(crate) fn log_line(line: &str, origin: &str, awaiting: &mut bool) -> &'static str {
    let json: Option<serde_json::Value> = if line.trim_start().starts_with('{') {
        serde_json::from_str(line).ok()
    } else {
        None
    };
    let expanded = json
        .as_ref()
        .and_then(|v| v.get("msg"))
        .and_then(|v| v.as_str())
        .unwrap_or(line)
        .replace("\\n", "\n");
    let marker = "access your zrok share at the following endpoints:";
    let same_origin = |value: &str| {
        let received = value.trim().trim_matches('"');
        url::Url::parse(origin).is_ok_and(|expected| {
            // zrok can report a bare hostname for its default HTTPS frontend.
            let bare_hostname = expected.port().is_none()
                && expected
                    .host_str()
                    .is_some_and(|host| received.eq_ignore_ascii_case(host));
            bare_hostname
                || (crate::tunnel::validate_public_url(received).is_ok()
                    && url::Url::parse(received).ok() == Some(expected))
        })
    };
    if let Some((_, list)) = expanded.split_once(marker) {
        *awaiting = true;
        if list.lines().any(same_origin) {
            *awaiting = false;
            return "zrok: reserved endpoint ready\n";
        }
        return "";
    }
    if *awaiting {
        *awaiting = false;
        if same_origin(&expanded) {
            return "zrok: reserved endpoint ready\n";
        }
    }
    let msg = expanded.to_ascii_lowercase();
    if msg.contains("unable to load environment")
        || msg.contains("zrok2 enable")
        || msg.contains("unauthorized")
    {
        return "zrok: account not enabled or unauthorized\n";
    }
    if msg.contains("already in use")
        || msg.contains("conflict")
        || msg.contains("not found")
        || msg.contains("unavailable name")
    {
        return "zrok: reserved name unavailable\n";
    }
    ""
}

fn reservation(exe: &Path, w: &Workspace) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Name {
        name: String,
        namespace_token: String,
        #[serde(default)]
        reserved: bool,
        #[serde(default)]
        share_token: String,
    }
    let bytes = controller(
        exe,
        &[
            "list",
            "names",
            "--json",
            "--namespace-token",
            &w.zrok_namespace,
        ],
    )?;
    let names: Vec<Name> = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Invalid zrok reservation response"))?;
    let mut matching = names
        .into_iter()
        .filter(|entry| entry.name == w.zrok_name && entry.namespace_token == w.zrok_namespace);
    if let Some(entry) = matching.next() {
        if entry.reserved && matching.next().is_none() {
            return Ok(entry.share_token);
        }
    }
    bail!("zrok name is not confirmed reserved and available. No share was started.")
}

// Controller output may contain credentials. Bound it in memory and never log it.
fn controller(exe: &Path, args: &[&str]) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::process::Stdio;
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("Could not start zrok reservation check")?;
    let mut stream = child
        .stdout
        .take()
        .context("zrok reservation check output unavailable")?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stream
            .by_ref()
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    });
    let until = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("zrok reservation check timed out or failed. No share was started.");
            }
        }
    };
    if !status.success() {
        bail!("Cannot verify the reserved zrok name. Check the account, namespace and controller connection.");
    }
    let rows = reader
        .join()
        .map_err(|_| anyhow::anyhow!("zrok reservation check failed"))??;
    if rows.len() > 1024 * 1024 {
        bail!("Oversized zrok controller response");
    }
    Ok(rows)
}

// Bind the receipt to one confirmed share, never to the reusable name alone.
fn receipt(w: &Workspace, token: &str) -> Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let identity = (
        &w.id,
        &w.zrok_namespace,
        &w.zrok_name,
        &w.public_url,
        w.port,
        token,
    );
    Ok(Sha256::digest(serde_json::to_vec(&identity)?).to_vec())
}

fn check_reserved_name(exe: &Path, w: &Workspace, state: &Path) -> Result<()> {
    let token = reservation(exe, w)?;
    if token.is_empty() {
        return Ok(());
    }
    let saved = std::fs::read(state.join("zrok-owner.sha256")).unwrap_or_default();
    if saved != receipt(w, &token)?
        || token.starts_with('-')
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        bail!("zrok name is not confirmed reserved and available. No share was started.");
    }
    // Manager holds the exclusive home lock and the old child has stopped.
    // A concurrent replacement has a different token. Never delete by name.
    controller(exe, &["delete", "share", &token])?;
    if !reservation(exe, w)?.is_empty() {
        bail!("zrok name is not confirmed reserved and available. No share was started.");
    }
    Ok(())
}

pub(crate) fn validate(w: &Workspace) -> Result<()> {
    for part in [&w.zrok_namespace, &w.zrok_name] {
        if part.is_empty()
            || part.len() > 128
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            bail!("Enter a valid zrok namespace and reserved name");
        }
    }
    crate::tunnel::validate_public_url(&w.public_url)?;
    if !Path::new(&w.zrok_executable).is_absolute() {
        bail!("Choose the absolute path to an installed zrok v2 executable");
    }
    Ok(())
}
pub(crate) fn spawn(
    w: &Workspace,
    secrets: &Secrets,
    state: &Path,
    supervisor: Option<&Path>,
) -> Result<ManagedProcess> {
    validate(w)?;
    if w.auth == "noauth" {
        bail!("zrok public access requires MCP authentication");
    }
    let exe = Path::new(&w.zrok_executable);
    if !exe.is_file() {
        bail!("zrok v2 executable not found. Local MCP remains available.");
    }
    #[cfg(windows)]
    if !exe
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        bail!("Select a native zrok v2 .exe file");
    }
    check_reserved_name(exe, w, state)?;
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg(crate::supervisor::ZROK_ARGUMENT).arg(exe);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = crate::process::command(exe, supervisor);
    cmd.args([
        "share",
        "public",
        &format!("http://127.0.0.1:{}", w.port),
        "--headless",
        "--force-local",
        "--name-selection",
        &format!("{}:{}", w.zrok_namespace, w.zrok_name),
    ]);
    let log = state.join("tunnel.log");
    private_write(&log, b"")?;
    ManagedProcess::spawn_zrok(
        &mut cmd,
        log,
        secrets.clone(),
        cfg!(windows) || (cfg!(unix) && supervisor.is_some()),
        &w.public_url,
    )
}

pub(crate) fn wait_connected(
    process: &mut ManagedProcess,
    w: &Workspace,
    secrets: &Secrets,
    log: &Path,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let alive = process.alive();
        let text = events::logs(log, 0, secrets)?.text;
        if !alive {
            if text.contains("account not enabled or unauthorized") {
                bail!("zrok account not enabled or unauthorized. Local MCP remains available.");
            }
            if text.contains("reserved name unavailable") {
                bail!("zrok reserved name unavailable. Local MCP remains available.");
            }
            bail!("zrok exited before confirming the configured public address. Check the account and reserved name.");
        }
        if text
            .lines()
            .any(|line| line.trim() == "zrok: reserved endpoint ready")
        {
            // The controller may publish the mapping shortly after readiness.
            match reservation(Path::new(&w.zrok_executable), w) {
                Ok(token) if !token.is_empty() && process.alive() => {
                    private_write(
                        &log.with_file_name("zrok-owner.sha256"),
                        &receipt(w, &token)?,
                    )?;
                    return Ok(w.public_url.trim_end_matches('/').to_owned());
                }
                Err(error) if Instant::now() >= deadline => return Err(error),
                _ => thread::sleep(Duration::from_millis(500)),
            }
        }
        if Instant::now() >= deadline {
            bail!("zrok did not confirm the configured public address. Check the reserved name and HTTPS origin.");
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod zrok_test {
    use super::*;

    #[test]
    fn accepts_bare_hostname_reported_by_zrok_v2() {
        let marker = "access your zrok share at the following endpoints:";
        let mut pending = false;
        let origin = "https://demo.example.test";

        assert_eq!(log_line(" demo.example.test", origin, &mut pending), "");
        for endpoint in ["demo.example.test.other.test", "demo.example.test/mcp"] {
            assert_eq!(log_line(marker, origin, &mut pending), "");
            assert_eq!(log_line(endpoint, origin, &mut pending), "");
        }
        let nondefault = "https://demo.example.test:8443";
        assert_eq!(log_line(marker, nondefault, &mut pending), "");
        assert_eq!(log_line("demo.example.test", nondefault, &mut pending), "");

        assert_eq!(log_line(marker, origin, &mut pending), "");
        assert_eq!(
            log_line(" demo.example.test", origin, &mut pending),
            "zrok: reserved endpoint ready\n"
        );
    }

    #[test]
    fn filters_readiness_and_sensitive_provider_output() {
        let origin = "https://demo.example.test";
        let mut pending = false;
        assert_eq!(
            log_line(
                r#"{"msg":"access your zrok share at the following endpoints:"}"#,
                origin,
                &mut pending
            ),
            ""
        );
        assert_eq!(
            log_line(
                r#"{"msg":" https://demo.example.test"}"#,
                origin,
                &mut pending
            ),
            "zrok: reserved endpoint ready\n"
        );
        assert_eq!(
            log_line(
                "access your zrok share at the following endpoints:",
                origin,
                &mut pending
            ),
            ""
        );
        assert_eq!(
            log_line("https://demo.example.test///", origin, &mut pending),
            ""
        );
        let ready = r#"{"level":"info","msg":"access your zrok share at the following endpoints:\n https://demo.example.test"}"#;
        assert_eq!(
            log_line(ready, origin, &mut pending),
            "zrok: reserved endpoint ready\n"
        );
        assert_eq!(
            log_line(
                "access your zrok share at the following endpoints:",
                origin,
                &mut pending
            ),
            ""
        );
        assert_eq!(
            log_line(
                " https://demo.example.test.other.test",
                origin,
                &mut pending
            ),
            ""
        );
        assert_eq!(
            log_line("request -> GET /mcp?token=private", origin, &mut pending),
            ""
        );
    }
}
