use crate::config::{Paths, Preferences, probe_env};
use crosspoint_desktop_status::{Device, Reachability};
use serde_json::{Value, json};
use std::{io, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const DEADLINE: Duration = Duration::from_secs(20);
const MAX_RESPONSE: u64 = 128 * 1024;

#[derive(Debug)]
pub enum ProbeError {
    Spawn,
    Protocol,
    Timeout,
    Cancelled,
}

pub async fn check(
    helper: &Path,
    paths: &Paths,
    prefs: &Preferences,
    cancel: CancellationToken,
) -> Result<Device, ProbeError> {
    run(helper, paths, prefs, cancel, true)
        .await?
        .ok_or(ProbeError::Protocol)
}

pub async fn validate(
    helper: &Path,
    paths: &Paths,
    prefs: &Preferences,
    cancel: CancellationToken,
) -> Result<(), ProbeError> {
    run(helper, paths, prefs, cancel, false).await.map(|_| ())
}

async fn run(
    helper: &Path,
    paths: &Paths,
    prefs: &Preferences,
    cancel: CancellationToken,
    scan: bool,
) -> Result<Option<Device>, ProbeError> {
    let mut command = Command::new(helper);
    probe_env(&mut command, paths, prefs);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW keeps the stdio handles.
    let mut child = command.spawn().map_err(|_| ProbeError::Spawn)?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let budget = if scan {
        DEADLINE
    } else {
        Duration::from_secs(5)
    };
    let exchange = async {
        handshake(&mut stdin, &mut stdout).await?;
        if scan {
            discover(&mut stdin, &mut stdout).await.map(Some)
        } else {
            Ok(None)
        }
    };
    let result = tokio::select! {
        result = timeout(budget, exchange) => {
            result.map_err(|_| ProbeError::Timeout).and_then(|result| result.map_err(|_| ProbeError::Protocol))
        },
        _ = cancel.cancelled() => Err(ProbeError::Cancelled),
    };
    drop(stdin);
    if !matches!(
        timeout(Duration::from_millis(500), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result
}

async fn send(stdin: &mut ChildStdin, request: Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    stdin.write_all(&line).await
}

async fn response(stdout: &mut BufReader<ChildStdout>, id: u32) -> io::Result<Value> {
    let mut line = Vec::new();
    if stdout
        .take(MAX_RESPONSE + 1)
        .read_until(b'\n', &mut line)
        .await?
        == 0
        || line.len() as u64 > MAX_RESPONSE
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let message: Value = serde_json::from_slice(&line)?;
    if message["jsonrpc"] != "2.0" || message["id"] != id || !message["result"].is_object() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(message["result"].clone())
}

async fn call(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    id: u32,
    tool: &str,
) -> io::Result<Value> {
    send(
        stdin,
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":tool,"arguments":{}}}),
    )
    .await?;
    let result = response(stdout, id).await?;
    result["structuredContent"]
        .is_object()
        .then(|| result["structuredContent"].clone())
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

async fn handshake(stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>) -> io::Result<()> {
    send(stdin, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"CrossPoint Reader Tray","version":env!("CARGO_PKG_VERSION")}
    }})).await?;
    if !response(stdout, 1).await?["protocolVersion"].is_string() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    send(
        stdin,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await
}

async fn discover(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) -> io::Result<Device> {
    let found = call(stdin, stdout, 2, "epaper_discover_devices").await?;
    if found["code"] == "NO_DEVICE_FOUND" {
        return Ok(Device::new(Reachability::NotFound, "", None, None));
    }
    let readers = found["data"]["devices"]
        .as_array()
        .ok_or(io::ErrorKind::InvalidData)?;
    if let Some(device) = selected_device(&found["data"]["selection"], readers)? {
        return Ok(device);
    }
    let status = call(stdin, stdout, 3, "epaper_get_status").await?;
    let device = match status["code"].as_str() {
        Some("MULTIPLE_DEVICES") => Device::new(
            Reachability::Multiple,
            "",
            None,
            u8::try_from(readers.len()).ok().filter(|count| *count > 1),
        ),
        Some("SELECTED_DEVICE_NOT_FOUND") => {
            Device::new(Reachability::SelectedMissing, "", None, None)
        }
        Some("NO_DEVICE_FOUND" | "WIFI_UNAVAILABLE") => {
            Device::new(Reachability::Unreachable, "", None, None)
        }
        _ if status["state"] == "completed" => {
            let id = status["device_id"].as_str();
            let alias = id
                .and_then(|id| readers.iter().find(|reader| reader["device_id"] == id))
                .and_then(|reader| reader["alias"].as_str());
            let model = status["data"]["model"]
                .as_str()
                .ok_or(io::ErrorKind::InvalidData)?;
            Device::new(Reachability::Reachable, alias.unwrap_or(model), id, None)
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    Ok(device)
}

fn selected_device(selection: &Value, readers: &[Value]) -> io::Result<Option<Device>> {
    let device = match selection["state"].as_str() {
        Some("ready") => {
            let reader = selection["device_index"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| readers.get(index))
                .ok_or(io::ErrorKind::InvalidData)?;
            let label = reader["alias"]
                .as_str()
                .or_else(|| reader["model"].as_str())
                .ok_or(io::ErrorKind::InvalidData)?;
            Device::new(
                Reachability::Reachable,
                label,
                reader["device_id"].as_str(),
                None,
            )
        }
        Some("multiple") => Device::new(
            Reachability::Multiple,
            "",
            None,
            u8::try_from(readers.len()).ok().filter(|count| *count > 1),
        ),
        Some("selected_missing") => Device::new(Reachability::SelectedMissing, "", None, None),
        Some("not_found") => Device::new(Reachability::NotFound, "", None, None),
        Some("unavailable") => return Err(io::ErrorKind::InvalidData.into()),
        // An older helper does not send selection metadata.
        _ => return Ok(None),
    };
    Ok(Some(device))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_uses_the_discovery_selection_and_never_guesses_a_reader() {
        let readers = [json!({"model":"X3"}), json!({"model":"X4","alias":"书房"})];
        let pick = |selection| selected_device(&selection, &readers);
        let selected = pick(json!({"state":"ready","device_index":1}))
            .unwrap()
            .unwrap();
        assert_eq!(selected.reachability, Reachability::Reachable);
        assert_eq!(selected.label.as_deref(), Some("书房"));
        let multiple = pick(json!({"state":"multiple"})).unwrap().unwrap();
        assert_eq!(multiple.reachability, Reachability::Multiple);
        assert_eq!(multiple.candidates, Some(2));
        let missing = pick(json!({"state":"selected_missing"})).unwrap().unwrap();
        assert_eq!(missing.reachability, Reachability::SelectedMissing);
        assert!(pick(json!({"state":"ready","device_index":2})).is_err());
        assert!(pick(Value::Null).unwrap().is_none());
    }
}
